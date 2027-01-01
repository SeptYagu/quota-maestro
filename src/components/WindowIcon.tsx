import type { Provider } from '../types';
import { ProviderLogo } from './ProviderLogo';

export const appIcon = new URL('../../app-icon.svg', import.meta.url).href;

const paths = {
  general: 'M3 6h5m4 0h9M3 12h10m4 0h4M3 18h3m4 0h11 M12 6a2 2 0 1 1-4 0 2 2 0 1 1 4 0 M17 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0 M10 18a2 2 0 1 1-4 0 2 2 0 1 1 4 0',
  overlay: 'M19 8V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3 M12 11h8a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-8a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2Z',
  rotation: 'M4 10a8 8 0 0 1 13.7-3.6L20 9m0-5v5h-5 M20 14a8 8 0 0 1-13.7 3.6L4 15m0 5v-5h5',
  history: 'M4 4v15a1 1 0 0 0 1 1h15 M8 15v-4m5 4V5m5 10V8',
  dsh: 'M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z M6 9l3 3-3 3m6 0h5',
  monitor: 'M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z M8 21h8m-4-4v4',
  check: 'm5 12 4 4L19 6',
  shield: 'M12 2c3 2 6 3 8 3v6c0 5-3.5 8.5-8 11-4.5-2.5-8-6-8-11V5c2 0 5-1 8-3Z M8.5 12l2.5 2.5 4.5-5',
  feedback: 'M5 4h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H10l-5 4v-4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z M8 9h8m-8 4h5',
  language: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M3 12h18 M12 3c-5 5-5 13 0 18 5-5 5-13 0-18',
  power: 'M12 2v10 M7.5 5a8.5 8.5 0 1 0 9 0',
  install: 'M12 3v12m-5-5 5 5 5-5 M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3',
  preview: 'M8 3h8M10 3v6L4 19a1.4 1.4 0 0 0 1 2h14a1.4 1.4 0 0 0 1-2L14 9V3M7 14h10',
  timeline: 'M3 18l6-8 5 4 7-9m-5 0h5v5',
  table: 'M5 4h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z M3 9h18M3 14h18M10 9v11',
} as const;

export type IconName = keyof typeof paths | Provider;

export function WindowIcon({ name, size = 20 }: { name: IconName; size?: number }) {
  if (name === 'minimax' || name === 'antigravity' || name === 'claude' || name === 'codex') {
    return <ProviderLogo provider={name} size={size} />;
  }
  return <svg aria-hidden="true" focusable="false" width={size} height={size} viewBox="0 0 24 24"
    fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round">
    <path d={paths[name]} />
  </svg>;
}
