import { useEffect, useState } from 'react';
import { liveSnapshots } from './liveSnapshots';
import { DisplayState } from '../types';
import { isProvider } from '../providers';

export function mergeDisplayState(current:DisplayState|null,next:DisplayState):DisplayState|null {
  if (!next || !Number.isSafeInteger(next.revision) || next.revision<0
    || !isProvider(next.effectiveProvider) || !isProvider(next.manualProvider)
    || (next.account != null && (typeof next.account.id!=='string' || !Number.isSafeInteger(next.account.number)))
    || typeof next.sourceKey!=='string' || !Number.isSafeInteger(next.sourceGeneration)
    || !Array.isArray(next.candidates) || !next.candidates.every(candidate => isProvider(candidate?.provider))
    || !Array.isArray(next.pauseReasons)) return current;
  return current&&current.revision>=next.revision?current:next;
}
export function useDisplayState(enabled = true) {
  const [display,setDisplay]=useState<DisplayState|null>(null);
  useEffect(() => {
    if (!enabled) return;
    return liveSnapshots<DisplayState>('display_updated', 'get_display_state', next =>
      setDisplay(current => mergeDisplayState(current, next)));
  }, [enabled]);
  return display;
}
