import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { hideAfter } from './hide-after';

describe('hideAfter', () => {
  let page: EventTarget;
  beforeEach(() => {
    vi.useFakeTimers();
    page = new EventTarget();
    vi.stubGlobal('document', page);
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('hides after 60 seconds, once', () => {
    const hide = vi.fn();
    hideAfter(hide);
    vi.advanceTimersByTime(59_999);
    expect(hide).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(hide).toHaveBeenCalledTimes(1);
    page.dispatchEvent(new Event('visibilitychange'));
    expect(hide).toHaveBeenCalledTimes(1);
  });

  it('hides when the page comes back after its timer was held back in the background', () => {
    const hide = vi.fn();
    hideAfter(hide);
    page.dispatchEvent(new Event('visibilitychange'));
    expect(hide).not.toHaveBeenCalled();
    vi.setSystemTime(Date.now() + 61_000); // the clock went on, the timer did not
    page.dispatchEvent(new Event('visibilitychange'));
    expect(hide).toHaveBeenCalledTimes(1);
  });

  it('stays quiet once stopped', () => {
    const hide = vi.fn();
    hideAfter(hide)();
    vi.advanceTimersByTime(120_000);
    expect(hide).not.toHaveBeenCalled();
  });
});
