(() => {
  const roots = [];
  const enter = (root, where, depth) => {
    roots.push([root, where]);
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) enter(el.shadowRoot, where === 'page' ? 'shadow' : where, depth);
      if (el.localName === 'iframe' && depth < 3) {
        let inner = null;
        try {
          inner = el.contentDocument;
        } catch {}
        if (inner) enter(inner, 'frame', depth + 1);
      }
    }
  };
  enter(document, 'page', 0);
  const all = (selector) => roots.flatMap(([root, where]) => [...root.querySelectorAll(selector)].map((el) => [el, where]));
  const any = (selector) => roots.some(([root]) => root.querySelector(selector));
  const shown = (selector) => all(selector).some(([el]) => el.checkVisibility());
  const finite = (x) => (Number.isFinite(x) ? x : null);
  const span = (ranges) => (ranges.length ? [finite(ranges.start(0)), finite(ranges.end(ranges.length - 1))] : null);

  const videos = all('video')
    .map(([v, where]) => {
      const box = v.getBoundingClientRect();
      return {
        shown: v.checkVisibility(),
        w: v.videoWidth,
        h: v.videoHeight,
        rw: box.width,
        rh: box.height,
        muted: v.muted || v.volume === 0,
        paused: v.paused,
        t: finite(v.currentTime),
        d: finite(v.duration),
        live: v.duration === Infinity,
        seekable: span(v.seekable),
        buffered: span(v.buffered),
        eme: v.mediaKeys !== null,
        tracks: v.textTracks.length,
        showing: [...v.textTracks].filter((track) => track.mode === 'showing').length,
        where,
      };
    })
    .sort((a, b) => b.rw * b.rh - a.rw * a.rh)
    .slice(0, 6);

  let bar = null;
  let widest = -1;
  for (const [el] of all('[role=slider], [role=progressbar], input[type=range]')) {
    if (/vol|bright|speed|zoom/i.test(el.getAttribute('aria-label') || '')) continue;
    const now = parseFloat(el.getAttribute('aria-valuenow') ?? el.value);
    const max = parseFloat(el.getAttribute('aria-valuemax') ?? el.max);
    const wide = el.getBoundingClientRect().width;
    if (Number.isFinite(now) && max > 0 && wide > widest) {
      bar = [now, max];
      widest = wide;
    }
  }

  const clock = /^-?(\d{1,2}:)?\d{1,2}:\d{2}$/;
  const label = all('span, div, time, p').some(([el]) => !el.childElementCount && clock.test(el.textContent.trim()));

  const ms = navigator.mediaSession;
  const meta = ms && ms.metadata;
  const session = ms && {
    metadata: !!meta,
    title: !!(meta && meta.title),
    artwork: !!(meta && meta.artwork.length),
    state: ms.playbackState,
  };

  const BOXES = {
    netflix: '.player-timedtext',
    prime: '.atvwebplayersdk-captions-text',
    disney: '.TimedTextOverlay, .hive-subtitle-renderer-line',
    shaka: '.shaka-text-container',
    max: '[data-testid="CueBoxContainer"]',
    hulu: '.ClosedCaption, .CaptionBox, #inband-closed-caption',
    peacock: '[data-t-subtitles="true"], [data-t="subtitles"]',
    youtube: '.ytp-caption-window-container, .caption-window',
  };
  const boxes = Object.keys(BOXES).filter((key) => any(BOXES[key]));
  const named = any('[class*="caption" i], [class*="subtitle" i], [class*="timedtext" i]');

  const SKIP = /^skip (?:the )?(intro|opening|recap|credits|outro)s?$/i;
  const NEXT = /^(?:next episode|play next(?: episode)?|next up|watch next|continue watching)$/i;
  const KINDS = { intro: 'intro', opening: 'intro', recap: 'recap', credits: 'credits', outro: 'credits' };
  let skip = null;
  let next = false;
  for (const [el] of all('button, [role=button], a')) {
    const text = el.getAttribute('aria-label') || el.textContent;
    if (text.length > 200) continue;
    const name = text.trim().replace(/\s+/g, ' ');
    if (name.length > 40) continue;
    let kind = SKIP.exec(name)?.[1];
    if (!kind && /^skip$/i.test(name)) kind = /intro|recap/i.exec(el.parentElement?.closest('[aria-label]')?.getAttribute('aria-label') || '')?.[0];
    const isNext = NEXT.test(name);
    if ((kind || isNext) && !el.disabled && el.checkVisibility()) {
      if (kind) skip = KINDS[kind.toLowerCase()];
      next ||= isNext;
    }
  }
  const skipKnown = shown(
    '[data-uia^="player-skip"], [class*="skipelement" i], button[class*="SkipButton-"], .SkipButton, button.skip-button, button:has([data-testid="skip-intro-icon"]), skip-button',
  );
  const nextKnown = shown(
    '[data-uia="next-episode-seamless-button"], [data-uia="interrupt-autoplay-continue"], #atvwebplayersdk-next-episode-button, [class*="nextupcard-button" i], [class*="UpNextButton-"], [data-testid="next-episode-button"], up-next-lite-v1',
  );

  return { vw: innerWidth, vh: innerHeight, videos, bar, label, session, boxes, named, skip, next, skipKnown, nextKnown };
})()
