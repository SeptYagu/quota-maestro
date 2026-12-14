//! Only a committed reading updates availability. Reprojection is a pure display change.
mod availability;
pub use availability::QuotaLayout;
use crate::{codex::CodexUsage, config::FiveHourBurnRateAlgorithm as Algorithm};
use serde::Serialize;

#[derive(Clone, Debug)]
pub struct Candidates { pub legacy:Option<f64>, pub weighted:Option<f64>, pub personalized:Option<f64>, pub learning:&'static str }
#[derive(Clone, Debug)]
pub struct Sample { pub usage:CodexUsage, pub candidates:Candidates }
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all="camelCase")]
pub struct Metadata {
    pub auto_quota_layout: QuotaLayout,
    pub presentation_revision:u64,
    pub settings_revision:u64,
    pub requested_algorithm:Option<Algorithm>,
    pub effective_algorithm:Option<Algorithm>,
    pub fallback_reason:Option<&'static str>,
    pub personal_learning_status:Option<&'static str>,
}
/// The last successful projection and the metadata describing exactly that value.
/// A failed refresh leaves this pair intact, including its revision.
#[derive(Clone, Debug)]
pub struct Published {
    pub usage: CodexUsage,
    pub metadata: Metadata,
}

#[derive(Default)]
pub struct Cache {
    availability: availability::Availability,
    pub source: Option<Sample>,
    pub published: Option<Published>,
}

impl Sample {
    pub fn project(&self, requested:Algorithm)->(CodexUsage,Option<Algorithm>,Option<&'static str>) {
        let c=&self.candidates;
        let options=match requested {
            Algorithm::Legacy=>vec![(Algorithm::Legacy,c.legacy)],
            Algorithm::Weighted=>vec![(Algorithm::Weighted,c.weighted),(Algorithm::Legacy,c.legacy)],
            Algorithm::Personalized=>vec![(Algorithm::Personalized,c.personalized),(Algorithm::Weighted,c.weighted),(Algorithm::Legacy,c.legacy)],
        };
        let selected=options.into_iter().find(|(_,v)|v.is_some_and(|v|v.is_finite() && v>=0.));
        let mut usage=self.usage.clone();usage.five_hour_burn_rate_per_hour=selected.and_then(|(_,v)|v);
        let effective=selected.map(|(a,_)|a);
        let reason=if effective==Some(requested){None}else if c.learning=="identityUnavailable" {Some("identityUnavailable")} else {Some(match effective{None=>"unavailable",Some(Algorithm::Weighted)=>"personalizedUnavailable",_=>"weightedUnavailable"})};
        (usage,effective,reason)
    }
}
impl Cache {
    pub fn reset_availability(&mut self) {
        self.availability = Default::default();
        if let Some(published) = &mut self.published {
            published.metadata.auto_quota_layout = QuotaLayout::Both;
        }
    }

    pub fn accept(&mut self, sample: Sample, raw: &crate::codex::RawCodexUsage, generation: u64, fresh: bool) {
        self.availability.observe(generation, raw.account_id.as_deref(), raw.quota_pool,
            &sample.usage, fresh);
        self.source = Some(sample);
    }

    pub fn project(&mut self, requested:Algorithm, settings_revision:u64, slow:bool)->Option<CodexUsage> {
        let source=self.source.as_ref()?;let (usage,effective,reason)=source.project(requested);
        let presentation_revision = self.published.as_ref().map_or(1, |p| p.metadata.presentation_revision + 1);
        let metadata=Metadata{presentation_revision,settings_revision,
            auto_quota_layout: self.availability.layout,
            requested_algorithm:Some(requested),effective_algorithm:effective,fallback_reason:reason,
            personal_learning_status:Some(if slow && matches!(source.candidates.learning,"active"|"accumulating") {"observationGap"}else{source.candidates.learning})};
        self.published = Some(Published { usage: usage.clone(), metadata });
        Some(usage)
    }
}

/// Caller holds this runtime's source_commit gate. No reader/learner is touched.
pub async fn reproject_locked<S:crate::tray::TrayPresentationSink>(sink:&S,state:&std::sync::Arc<crate::commands::ProviderRuntime>) {
    let settings=state.settings.lock().await.clone();
    let pref = settings.preference(state.provider);
    let slow = state.polling.lock().unwrap_or_else(|p| p.into_inner()).healthy_interval_seconds(&pref) > 90;
    let usage = state.presentation.lock().unwrap_or_else(|p| p.into_inner()).project(
        pref.five_hour_burn_rate_algorithm,
        state.applied_settings_revision.load(std::sync::atomic::Ordering::Acquire),
        slow,
    );
    let Some(usage) = usage else { return; };
    let status=*state.tray_read_status.lock().await;
    {
        let _tray=state.tray_gate.lock().unwrap_or_else(|p|p.into_inner());
        if state.is_displayed(){sink.present(crate::tray::runtime_presentation(state,&settings,Some(&usage),status));}
    }
    crate::monitor::publish_runtime(sink, state).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selector_preserves_zero_and_weekly_and_reports_honest_fallback() {
        let usage:CodexUsage=serde_json::from_value(serde_json::json!({"fiveHourRemainingPercent":80,"fiveHourBurnRatePerHour":1,"weekRemainingPercent":90,"weekBurnRatePerHour":7,"creditsDisplay":"0","creditsBalance":null,"hasCredits":false,"fiveHourResetsAt":2000,"weekResetsAt":3000,"fetchedAt":1000})).unwrap();
        let mut sample=Sample{usage,candidates:Candidates{legacy:Some(1.),weighted:Some(2.),personalized:Some(0.),learning:"active"}};
        let (u,a,r)=sample.project(Algorithm::Personalized);assert_eq!(u.five_hour_burn_rate_per_hour,Some(0.));assert_eq!(a,Some(Algorithm::Personalized));assert_eq!(r,None);assert_eq!(u.week_burn_rate_per_hour,Some(7.));assert_eq!(u.fetched_at,1000);
        sample.candidates.personalized=None;assert_eq!(sample.project(Algorithm::Personalized).1,Some(Algorithm::Weighted));
        sample.candidates.weighted=Some(f64::NAN);assert_eq!(sample.project(Algorithm::Weighted).1,Some(Algorithm::Legacy));
        sample.candidates.legacy=None;assert_eq!(sample.project(Algorithm::Personalized).1,None);
    }
}
