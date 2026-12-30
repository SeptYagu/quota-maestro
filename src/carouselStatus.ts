import type { DisplayState } from './types';

// A hidden window can still have a focus or hover event in flight.
const pausePriority = ['hidden', 'interaction', 'focus', 'hover'] as const;

export function carouselStatusKey({ status, pauseReasons }: DisplayState) {
  if (status === 'paused') {
    const reason = pausePriority.find(value => pauseReasons.includes(value));
    if (reason) return `carouselStatus_paused_${reason}`;
  }
  return `carouselStatus_${status}`;
}
