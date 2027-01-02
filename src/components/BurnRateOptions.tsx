import { useTranslation } from 'react-i18next';
import { CodexUsage, FiveHourBurnRateAlgorithm, Provider, SettingsPatch } from '../types';

export function BurnRateOptions({provider,algorithm,usage,onPatchSettings}:{
  provider:Provider;algorithm:FiveHourBurnRateAlgorithm;usage?:CodexUsage|null;
  onPatchSettings:(patch:SettingsPatch)=>void;
}) {
  const {t}=useTranslation();
  const effective = usage?.effectiveAlgorithm;
  return <>
    <label className="setting-row setting-select" htmlFor={`${provider}-burn-algorithm`}>
      <span>{t('burnAlgorithm')}</span>
      <select id={`${provider}-burn-algorithm`} value={algorithm}
        onChange={event=>onPatchSettings({providerPreferences:{[provider]:{fiveHourBurnRateAlgorithm:event.target.value as FiveHourBurnRateAlgorithm}}})}
        className="window-select">
        {(['legacy','weighted','personalized'] as const).map(value=><option key={value} value={value}>{t(`burnAlgorithm_${value}`)}</option>)}
      </select>
    </label>
    {effective && effective !== algorithm && <p role="status" className="setting-hint">
      {t('burnTemporary', { algorithm: t(`burnAlgorithm_${effective}`) })}
    </p>}
  </>;
}
