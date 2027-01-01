import { useTranslation } from 'react-i18next';
import type { SettingsPatch } from '../../types';

interface HistoryModeProps {
  className: string;
  labelClassName?: string;
  showUsed: boolean;
  save: (patch: SettingsPatch) => void;
}

export function HistoryMode({ className, labelClassName, showUsed, save }: HistoryModeProps) {
  const { t } = useTranslation();
  return (
    <label className={className}>
      <span className={labelClassName}>{t('historyTimelineModeLabel')}</span>
      <select className="window-select" value={showUsed ? 'used' : 'remaining'}
        onChange={event => {
          const used = event.target.value === 'used';
          if (used !== showUsed) save({ historyShowUsed: used });
        }}>
        <option value="remaining">{t('historyTimelineModeRemaining')}</option>
        <option value="used">{t('historyTimelineModeUsed')}</option>
      </select>
    </label>
  );
}
