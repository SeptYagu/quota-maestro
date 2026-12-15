import { useRef, useState } from 'react';
import { Channel, invoke } from '@tauri-apps/api/core';

const errors = ['missing', 'busy', 'launch'] as const;
type LoginError = typeof errors[number] | 'unknown';
export type ClaudeLoginPhase = 'launching' | 'opened' | 'signedIn' | 'notSignedIn';

/**
 * Opens `claude auth login` in its own window. Settings-window lifetime, so
 * switching provider pages keeps an open window's state; nothing runs until
 * the button is clicked.
 */
export function useClaudeLogin() {
  const [phase, setPhase] = useState<ClaudeLoginPhase | null>(null);
  const [error, setError] = useState<LoginError | null>(null);
  /** Changes when a window closed, so the connection status is read again. */
  const [revision, setRevision] = useState(0);
  const running = useRef(false);

  const open = async () => {
    if (running.current) return;
    running.current = true;
    setPhase('launching');
    setError(null);
    const finished = new Channel<boolean>();
    finished.onmessage = signedIn => {
      running.current = false;
      setPhase(signedIn ? 'signedIn' : 'notSignedIn');
      setRevision(value => value + 1);
    };
    try {
      await invoke('sign_in_claude_cli', { finished });
      if (running.current) setPhase('opened');
    } catch (failure) {
      running.current = false;
      setPhase(null);
      setError(errors.find(key => key === failure) ?? 'unknown');
    }
  };

  return { phase, error, revision, open };
}

export type ClaudeLogin = ReturnType<typeof useClaudeLogin>;
