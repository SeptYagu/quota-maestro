import React from 'react';
import { createRoot } from 'react-dom/client';
import { OverlayView } from '/src/components/OverlayView';
import { SettingsView } from '/src/components/SettingsView';
import { TrayMenuView } from '/src/components/TrayMenuView';
import { setProtectionFixture } from './tauri-stub.js';
import { DEFAULT_SETTINGS } from '/src/types';
import { mergeSettingsPatch } from '/src/providerSettings';
import i18n from '/src/i18n';
import '/src/index.css';
const root = createRoot(document.getElementById('root')!);
const now = Math.floor(Date.now() / 1000);
const usage = { fiveHourRemainingPercent: 69, fiveHourBurnRatePerHour: 16.8, weekRemainingPercent: 62, weekBurnRatePerHour: 0.6, creditsDisplay: '12.50', creditsBalance: '12.50', hasCredits: true, fiveHourResetsAt: now + 18000, weekResetsAt: now + 604800, fetchedAt: now };
window.qa = { text: key => i18n.t(key), render: async (settings, edge = null, missing = false, view = 'overlay', fixture = 'normal') => {
        await i18n.changeLanguage(settings.language);
        const s = mergeSettingsPatch(DEFAULT_SETTINGS, settings);
        const order = ['codex', 'claude', 'dsh', 'antigravity'];
        const samples = {
            codex: usage,
            claude: { ...usage, fiveHourRemainingPercent: 41, weekRemainingPercent: 38, hasCredits: false },
            dsh: { ...usage, fiveHourRemainingPercent: 23, weekRemainingPercent: 12 },
            antigravity: { ...usage, fiveHourRemainingPercent: 55, weekRemainingPercent: 48, hasCredits: false },
        };
        const monitors = Object.fromEntries(order.map(provider => [provider, {
            provider, sourceKey: provider, sourceGeneration: 0, revision: 1, monitorEnabled: s.providerPreferences[provider].monitorEnabled,
            available: true, health: 'current', error: null, usage: {...samples[provider],sourceKey:provider,sourceGeneration:0},
        }]));
        setProtectionFixture(fixture, s, monitors);
        const sample = fixture === 'full' ? { ...usage, fiveHourRemainingPercent: 100, weekRemainingPercent: 100 }
            : fixture === 'argon' ? { ...usage, fiveHourRemainingPercent: 100, weekRemainingPercent: 100,
                argonWeekRemainingPercent: 100, argonWeekResetsAt: usage.weekResetsAt, hasCredits: false }
            : fixture === 'onePercent' ? { ...usage, fiveHourRemainingPercent: 1, weekRemainingPercent: 1 }
            : fixture === 'sevenPercent' ? { ...usage, fiveHourRemainingPercent: 7, weekRemainingPercent: 7 }
            : fixture === 'empty' ? { ...usage, fiveHourRemainingPercent: 0, weekRemainingPercent: 0 }
            : ['multi','carousel'].includes(fixture) ? samples[s.provider] : usage;
        root.render(view === 'settings' ? <SettingsView settings={s} onPatchSettings={() => { }}/> : view === 'tray'
            ? <TrayMenuView settings={s} onPatchSettings={() => { }}/>
            : <OverlayView settings={s} usage={missing ? null : sample} isLoading={missing}
                monitors={['multi','carousel'].includes(fixture) ? monitors : {}}
                onCycleProvider={fixture === 'multi' ? async () => {
                    await window.qa.render({ ...settings, provider: order[(order.indexOf(s.provider) + 1) % 4] }, edge, missing, view, fixture);
                } : undefined}
                dockState={edge ? { docked: true, expanded: false, hidden: false, edge } : undefined}/>);
        await document.fonts.ready;
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    } };
