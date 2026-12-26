// Production React assets + offline monitor and window fixtures for the Windows probe.
import { build } from 'vite';
import { resolve } from 'node:path';

const stub = resolve('scripts/display-controls-qa/tauri-stub.js');
const readings = `
  const reading = (n, revision) => ({
    provider: 'codex', monitorEnabled: true, health: 'current', sourceKey: 'codex',
    sourceGeneration: 0, revision, available: true,
    usage: {
      fiveHourRemainingPercent: n, weekRemainingPercent: 62, creditsDisplay: '12.50',
      creditsBalance: '12.50', hasCredits: true, sourceKey: 'codex', sourceGeneration: 0,
      fetchedAt: Date.now()/1000, fiveHourResetsAt: Date.now()/1000 + 8300,
      weekResetsAt: Date.now()/1000 + 288000,
    },
  });
  let monitors = [reading(69, 1)];
  window.change = (n, revision) => events.emit('monitor_updated', reading(n, revision));
  window.hidePanel = () => events.emit('tray_menu_hidden', 1);
`;

await build({
  configFile: 'vite.config.ts',
  build: { outDir: 'output/renderer-probe/dist', emptyOutDir: false },
  resolve: { alias: {
    '@tauri-apps/api/window': stub,
    '@tauri-apps/api/core': stub,
    '@tauri-apps/api/event': stub,
  } },
  plugins: [{
    name: 'offline-renderer',
    enforce: 'pre',
    transform(code, id) {
      if (!id.endsWith('display-controls-qa/tauri-stub.js')) return;
      const edits = [
        ['scaleFactor: async', `label: location.hash.slice(1) || 'main',
          isVisible: async () => !document.hidden, isMinimized: async () => false,
          scaleFactor: async`],
        ['let protection = null;', `let protection = {provider:'codex', enabled:false,
          revision:1, summary:'off', targets:[], pausedThreads:[]};`],
        ['let monitors = [];', readings],
        ['return monitors;', `return monitors;
          if (cmd === 'get_settings') return {settings:{...DEFAULT_SETTINGS, language:'zh-CN'}, revision:0};
          if (cmd === 'get_dock_state') return {docked:false, edge:null, expanded:true, hidden:false};`],
      ];
      for (const [key, value] of edits) {
        if (!code.includes(key)) throw new Error('Unexpected Tauri test fixture: ' + key);
        code = code.replace(key, value);
      }
      return "import {DEFAULT_SETTINGS} from '/src/types';\n" + code;
    },
  }],
});
