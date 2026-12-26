import { useTranslation } from 'react-i18next';
import { OverlaySettings, SettingsPatch } from '../types';
import { PauseMessageInput } from './PauseMessageInput';

export function CodexOptions({settings,disabled,onPatchSettings}:{
  settings:OverlaySettings;disabled:boolean;onPatchSettings:(patch:SettingsPatch)=>void;
}) {
  const {t}=useTranslation();
  const pause = t('pauseLiteral');
  return <section className="space-y-3 border border-slate-200 dark:border-slate-700 rounded-lg p-2.5" aria-label={t('codexOptions')}>
    <PauseMessageInput id="codex-five-hour-message" label={t('pauseFiveHourMessage')} value={settings.autoPauseFiveHourMessage??pause}
      defaultValue={pause} disabled={disabled} onSave={autoPauseFiveHourMessage=>onPatchSettings({autoPauseFiveHourMessage})} />
    <p className="text-[11px] text-slate-500 dark:text-slate-400">{t('pauseOnlyHint')}</p>
    <PauseMessageInput id="codex-weekly-message" label={t('pauseWeeklyMessage')} value={settings.autoPauseWeeklyMessage??pause}
      defaultValue={pause} disabled={disabled} onSave={autoPauseWeeklyMessage=>onPatchSettings({autoPauseWeeklyMessage})} />
  </section>;
}
