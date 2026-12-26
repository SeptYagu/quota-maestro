export const claudeLogin = {
  'en-US': {
    open: 'Open sign-in window',
    opened: 'Finish signing in in the Claude Code window and your browser. Limits are read again when the window closes.',
    signedIn: 'Signed in to Claude Code. Live readings resume.',
    notSignedIn: 'Claude Code is still not signed in. If the window closed with an error, run claude auth login in a terminal to read it.',
    error: {
      missing: 'Claude Code was not found. Install it, or run claude auth login in a terminal.',
      busy: 'A sign-in window is already open.',
      launch: 'Could not open Claude Code. Run claude auth login in a terminal.',
      unknown: 'The sign-in window did not open. Run claude auth login in a terminal.',
    },
  },
  'zh-CN': {
    open: '打开登录窗口',
    opened: '请在 Claude Code 窗口和浏览器中完成登录。窗口关闭后会重新读取额度。',
    signedIn: '已登录 Claude Code，实时读数已恢复。',
    notSignedIn: 'Claude Code 仍未登录。如果窗口因出错而关闭，请在终端运行 claude auth login 查看原因。',
    error: {
      missing: '未找到 Claude Code。请先安装，或在终端运行 claude auth login。',
      busy: '登录窗口已经打开。',
      launch: '无法打开 Claude Code。请在终端运行 claude auth login。',
      unknown: '登录窗口未能打开。请在终端运行 claude auth login。',
    },
  },
  'zh-Hant': {
    open: '開啟登入視窗',
    opened: '請在 Claude Code 視窗和瀏覽器中完成登入。視窗關閉後會重新讀取額度。',
    signedIn: '已登入 Claude Code，即時讀數已恢復。',
    notSignedIn: 'Claude Code 仍未登入。如果視窗因錯誤而關閉，請在終端機執行 claude auth login 查看原因。',
    error: {
      missing: '找不到 Claude Code。請先安裝，或在終端機執行 claude auth login。',
      busy: '登入視窗已經開啟。',
      launch: '無法開啟 Claude Code。請在終端機執行 claude auth login。',
      unknown: '登入視窗未能開啟。請在終端機執行 claude auth login。',
    },
  },
  'ru-RU': {
    open: 'Открыть окно входа',
    opened: 'Завершите вход в окне Claude Code и в браузере. Когда окно закроется, лимиты будут прочитаны снова.',
    signedIn: 'Вход в Claude Code выполнен. Данные снова обновляются.',
    notSignedIn: 'Вход в Claude Code так и не выполнен. Если окно закрылось с ошибкой, выполните claude auth login в терминале, чтобы её увидеть.',
    error: {
      missing: 'Claude Code не найден. Установите его или выполните claude auth login в терминале.',
      busy: 'Окно входа уже открыто.',
      launch: 'Не удалось запустить Claude Code. Выполните claude auth login в терминале.',
      unknown: 'Окно входа не открылось. Выполните claude auth login в терминале.',
    },
  },
};
