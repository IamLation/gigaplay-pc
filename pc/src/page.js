// The app's page as our player sees it (crate::page), in a world of the page's own that its scripts
// can't see: it shares the page's elements, not its scripts' objects. Called with a verb and its
// argument, both ours; what it keeps between calls lives on its own global and goes with the page.
//   state          the film (the largest video playing with sound: a muted, small or short one is
//                  a preview), its position and length, its state, height, title, picture and
//                  captions; how many videos the page has; the kind of text field that has the
//                  focus and how many times one took it
//   stage(on)      the film over everything, edge to edge, the page hidden around it; its captions
//                  kept (adapted from TesFlix, lib/netflix.js STAGE_ON, by its author's permission)
//   lift(px)       the captions held above our controls, px at the window's foot (0: back down)
//   play, pause, seek(s), skip(by)   on the film itself (null: no film)
//   cc(id)         those captions shown, the service's own ('own') or a text track, or none (null);
//                  the others hidden, never disabled, so a player reading them goes on
//   leave(how)     'history': back, if the address changed as the film started; 'netflix' and
//                  'browse': Netflix's way out; 'close': the middle of its player's back or close key
(verb, arg) => {
  const g = (globalThis.gigaplay ??= { n: 0, ids: new WeakMap(), addr: '', at: 0, foot: 0, lift: 0, field: null, fields: 0 });
  const PREVIEW = '.tst-video-overlay-player-html5, [data-gsp-shortform-player] video, video.marqueeVideo, #ad-video-player';
  const CAPTIONS =
    '.player-timedtext, .atvwebplayersdk-captions-text, [data-t-subtitles="true"], [data-t="subtitles"], .TimedTextOverlay, .shaka-text-container, [data-testid="CueBoxContainer"], .ClosedCaption, #inband-closed-caption, .ytp-caption-window-container';
  const TITLES = [
    ['.atvwebplayersdk-title-text', '.atvwebplayersdk-subtitle-text'],
    ['[data-testid="metadata-title"]', ''],
    ['[data-testid="player-ux-asset-title"]', '[data-testid="player-ux-season-episode"]'],
    ['.PlayerMetadata__titleText', '.PlayerMetadata__subTitle'],
  ];
  const TYPED = ['text', 'search', 'email', 'url', 'tel', 'number', 'password'];
  const BRANDS = /^(netflix|prime video|amazon|amazon\.com|peacock|hulu|disney\+|max|hbo max|paramount\+|youtube( tv)?|twitch|crunchyroll|apple tv\+?)$/i;
  const CLOSE = /^(back|go back|close|exit|close player|exit player|back to browse|back to browsing)$/i;
  const html = document.documentElement;
  const clip = (s) => String(s || '').replace(/\s+/g, ' ').trim().slice(0, 120);
  const finite = (x) => (Number.isFinite(x) ? x : null);
  const area = (v) => {
    const b = v.getBoundingClientRect();
    return b.width * b.height;
  };
  const loud = (v) => !v.muted && v.volume > 0;

  const videos = () => {
    const roots = [];
    const enter = (root, depth) => {
      roots.push(root);
      for (const el of root.querySelectorAll('*')) {
        if (el.shadowRoot) enter(el.shadowRoot, depth);
        if (el.localName === 'iframe' && depth < 3) {
          let inner = null;
          try {
            inner = el.contentDocument;
          } catch {}
          if (inner) enter(inner, depth + 1);
        }
      }
    };
    enter(document, 0);
    return roots.flatMap((root) => [...root.querySelectorAll('video')]);
  };

  const film = (all = videos()) => {
    const shown = all.filter((v) => {
      const b = v.getBoundingClientRect();
      return v.checkVisibility() && v.videoWidth > 0 && b.width >= 200 && b.height >= 100 && !v.matches(PREVIEW);
    });
    shown.sort((a, b) => loud(b) - loud(a) || area(b) - area(a));
    return shown[0] || null;
  };

  // Each film gets a number of its own: another element, or another source in the same one.
  const record = (v) => {
    let r = g.ids.get(v);
    if (!r || r.src !== v.currentSrc) {
      r = { id: ++g.n, src: v.currentSrc, back: Date.now() - g.at < 30000, dur: null, title: '', sub: '' };
      g.ids.set(v, r);
    }
    return r;
  };

  // Its length: its own, else its seekable range (not one only its buffer reaches), else its player's
  // slider; a length once found is kept for the film. Live: no end.
  const length = (v, r) => {
    let base = 0;
    let dur = v.duration > 0 && v.duration < 86400 ? v.duration : null;
    const live = v.duration === Infinity;
    if (!dur && !live && v.seekable.length) {
      const start = v.seekable.start(0);
      const end = v.seekable.end(v.seekable.length - 1);
      const loaded = v.buffered.length ? v.buffered.end(v.buffered.length - 1) : null;
      if (end - start > 60 && (loaded == null || Math.abs(end - loaded) > 1)) [base, dur] = [start, end - start];
    }
    if (!dur && !live) {
      let widest = -1;
      for (const el of document.querySelectorAll('[role=slider], [role=progressbar], input[type=range]')) {
        if (/vol|bright|speed|zoom/i.test(el.getAttribute('aria-label') || '')) continue;
        const max = parseFloat(el.getAttribute('aria-valuemax') ?? el.max);
        const wide = el.getBoundingClientRect().width;
        if (max > 60 && wide > widest) [dur, widest] = [max, wide];
      }
    }
    if (dur) r.dur = dur;
    return { base, dur: live ? null : r.dur, live };
  };

  const titled = (r) => {
    const meta = navigator.mediaSession && navigator.mediaSession.metadata;
    let title = '';
    let sub = '';
    if (meta && meta.title) [title, sub] = [meta.title, meta.artist || meta.album];
    const nf = !title && document.querySelector('[data-uia="video-title"]');
    if (nf) {
      const show = nf.querySelector('h4');
      title = show ? show.textContent : nf.textContent;
      if (show) sub = [...nf.querySelectorAll('span')].map((e) => clip(e.textContent)).filter(Boolean).join(' · ');
    }
    for (const [name, line] of title ? [] : TITLES) {
      const el = document.querySelector(name);
      if (!el || !clip(el.textContent)) continue;
      title = el.textContent;
      sub = line ? (document.querySelector(line) || {}).textContent : '';
      break;
    }
    if (clip(title)) [r.title, r.sub] = [clip(title), clip(sub)];
    if (!r.title) {
      const parts = document.title
        .split(/\s+[|\-–—·]\s+/)
        .map((p) => clip(p.replace(/^(amazon\.com:\s*)?(watch\s+)?/i, '').replace(/\s+online$/i, '')))
        .filter((p) => p && !BRANDS.test(p));
      return { title: parts[0] || '', sub: parts[1] || '' };
    }
    return { title: r.title, sub: r.sub };
  };

  const css = () =>
    'html[data-gp-stage], html[data-gp-stage] body { background: #000 !important; overflow: hidden !important; cursor: none !important; }' +
    ' html[data-gp-stage], html[data-gp-stage] * { scrollbar-width: none !important; } html[data-gp-stage] ::-webkit-scrollbar { display: none !important; }' +
    ' html[data-gp-stage] body * { visibility: hidden !important; transition: none !important; }' +
    ' html[data-gp-stage] [data-gp-up] { visibility: visible !important; transform: none !important; translate: none !important; rotate: none !important; scale: none !important; animation: none !important; container-type: normal !important; filter: none !important; backdrop-filter: none !important; perspective: none !important; contain: none !important; clip-path: none !important; overflow: visible !important; opacity: 1 !important; will-change: auto !important; z-index: auto !important; background: #000 !important; mask: none !important; }' +
    ' html[data-gp-stage] video[data-gp-film] { visibility: visible !important; position: fixed !important; left: 0 !important; top: 0 !important; width: 100vw !important; height: 100vh !important; max-width: none !important; max-height: none !important; margin: 0 !important; object-fit: contain !important; background: #000 !important; z-index: 2147483646 !important; transform: none !important; border-radius: 0 !important; opacity: 1 !important; }' +
    ' html[data-gp-stage] [data-gp-cc], html[data-gp-stage] [data-gp-cc] * { visibility: visible !important; }' +
    ` html[data-gp-stage] [data-gp-cc] { z-index: 2147483647 !important; pointer-events: none !important; translate: 0 ${-g.lift}px !important; }` +
    ' html[data-gp-stage] [data-gp-cc="static"] { position: relative !important; }' +
    ' html[data-gp-stage] [data-gp-ccup] { transform: none !important; translate: none !important; scale: none !important; filter: none !important; backdrop-filter: none !important; perspective: none !important; contain: none !important; clip-path: none !important; mask: none !important; opacity: 1 !important; isolation: auto !important; will-change: auto !important; z-index: auto !important; overflow: visible !important; }' +
    ' html[data-gp-stage] video::-webkit-media-controls { display: none !important; }';
  const style = () => {
    let s = document.getElementById('gigaplay-stage');
    if (!s) {
      s = document.createElement('style');
      s.id = 'gigaplay-stage';
      (document.head || html).appendChild(s);
    }
    const text = css();
    if (s.textContent !== text) s.textContent = text;
  };
  const MARKS = ['data-gp-film', 'data-gp-up', 'data-gp-cc', 'data-gp-ccup'];
  const unmark = () => {
    for (const el of document.querySelectorAll(MARKS.map((m) => `[${m}]`).join(', '))) for (const m of MARKS) el.removeAttribute(m);
  };
  const keepCaptions = () => {
    if (g.ccOff) {
      for (const el of document.querySelectorAll('[data-gp-cc], [data-gp-ccup]')) for (const m of ['data-gp-cc', 'data-gp-ccup']) el.removeAttribute(m);
      return;
    }
    for (const el of document.querySelectorAll(CAPTIONS)) {
      if (el.hasAttribute('data-gp-cc') || el.closest('[data-gp-cc]')) continue;
      el.setAttribute('data-gp-cc', getComputedStyle(el).position === 'static' ? 'static' : '');
      for (let up = el.parentElement; up && up !== html; up = up.parentElement) up.setAttribute('data-gp-ccup', '');
    }
  };
  const covers = (v) => {
    const b = v.getBoundingClientRect();
    return b.width >= innerWidth - 2 && b.height >= innerHeight - 2 && b.left <= 1 && b.top <= 1;
  };
  const stage = (on) => {
    const v = film();
    if (!on || !v || v.getRootNode() !== document) {
      html.removeAttribute('data-gp-stage');
      unmark();
      const s = document.getElementById('gigaplay-stage');
      if (s) s.remove();
      g.foot = g.lift = 0;
      return false;
    }
    unmark();
    v.setAttribute('data-gp-film', '');
    for (let up = v.parentElement; up && up !== html; up = up.parentElement) up.setAttribute('data-gp-up', '');
    keepCaptions();
    style();
    html.setAttribute('data-gp-stage', '');
    return covers(v);
  };
  // 0 nothing staged, 1 staged without filling the window, 2 filling it.
  const staged = (v) => {
    if (!html.hasAttribute('data-gp-stage')) return 0;
    if (!v.hasAttribute('data-gp-film') || !document.getElementById('gigaplay-stage')) return 0;
    keepCaptions();
    return covers(v) ? 2 : 1;
  };

  // How far the captions' words must rise to clear our controls: their lowest line, as it would sit
  // without our lift, against the foot; never lowered while the controls show.
  const lift = () => {
    if (!g.foot) g.lift = 0;
    else {
      let low = 0;
      for (const box of document.querySelectorAll('[data-gp-cc]'))
        for (const el of [box, ...box.querySelectorAll('*')]) {
          if (!clip(el.textContent)) continue;
          const b = el.getBoundingClientRect();
          if (b.height > 0) low = Math.max(low, b.bottom + g.lift);
        }
      g.lift = Math.max(g.lift, Math.ceil(low - (innerHeight - g.foot) + 8));
    }
    if (document.getElementById('gigaplay-stage')) style();
    return g.lift;
  };

  // The text field with the focus, through open shadow roots and frames of this site: its kind,
  // never its words. A field taking the focus again counts as a new one.
  const typing = () => {
    let el = document.activeElement;
    for (let i = 0; el && i < 8; i++) {
      let inner = el.shadowRoot && el.shadowRoot.activeElement;
      if (!inner && el.localName === 'iframe') {
        try {
          inner = el.contentDocument && el.contentDocument.activeElement;
        } catch {}
      }
      if (!inner || inner === el) break;
      el = inner;
    }
    let kind = '';
    if (el && !el.disabled && !el.readOnly) {
      if (el.isContentEditable || el.localName === 'textarea') kind = 'text';
      else if (el.localName === 'input') kind = TYPED.find((t) => t === (el.type || 'text').toLowerCase()) || '';
    }
    const now = kind ? el : null;
    if (now !== g.field) {
      g.field = now;
      if (now) g.fields++;
    }
    return { focus: kind, focusn: g.fields };
  };

  const tracks = (v) =>
    [...v.textTracks].flatMap((t, i) => (/^(subtitles|captions)$/.test(t.kind) && (t.label || t.language) ? [['t' + i, t]] : []));
  // The captions the service draws itself, in its own box, are a track of their own ('own'),
  // there once its box has shown words for this film; shown unless the car turned them off, which
  // hides the box while the film is ours. Never two at once: while its own show, none of the
  // video's text tracks does.
  const captions = (v, r) => {
    if ([...document.querySelectorAll(CAPTIONS)].some((el) => clip(el.textContent))) r.own = true;
    const list = tracks(v);
    const own = r.own && !g.ccOff;
    for (const [, t] of own ? list : []) if (t.mode === 'showing') t.mode = 'hidden';
    if (!r.own && !list.length) return null;
    const on = own ? ['own'] : list.find(([, t]) => t.mode === 'showing');
    const named = list.map(([id, t]) => ({ id, label: clip(t.label || t.language) }));
    return { on: on ? on[0] : null, list: r.own ? [{ id: 'own', label: '' }, ...named] : named };
  };
  const cc = (v, id) => {
    g.ccOff = id !== 'own';
    for (const [each, t] of tracks(v)) {
      if (each === id) t.mode = 'showing';
      else if (t.mode === 'showing') t.mode = 'hidden';
    }
    if (html.hasAttribute('data-gp-stage')) keepCaptions();
    return true;
  };
  // Media Session's largest picture, as the page gives it.
  const artwork = () => {
    const meta = navigator.mediaSession && navigator.mediaSession.metadata;
    const size = (a) => Math.max(0, ...String(a.sizes || '').split(/\s+/).map((s) => s.split('x').reduce((w, h) => w * h) || 0));
    const art = [...((meta && meta.artwork) || [])].filter((a) => /^https:/.test(a.src)).sort((a, b) => size(b) - size(a))[0];
    return art ? art.src : '';
  };

  const state = () => {
    if (location.href !== g.addr) [g.addr, g.at] = [location.href, g.addr ? Date.now() : 0];
    const all = videos();
    const v = film(all);
    const field = typing();
    if (!v) return Object.assign({ video: 'none', film: 0, _staged: 0, _videos: all.length }, field);
    const r = record(v);
    const { base, dur, live } = length(v, r);
    const t = v.currentTime - base;
    let buf = t;
    for (let i = 0; i < v.buffered.length; i++) if (v.buffered.start(i) <= v.currentTime + 0.5) buf = Math.max(buf, v.buffered.end(i) - base);
    const ready = loud(v) && area(v) >= (innerWidth * innerHeight) / 2 && (live || !dur || dur >= 300);
    const words = titled(r);
    const s = staged(v);
    if (s && g.foot) lift();
    return {
      video: ready ? 'ready' : 'preview',
      film: r.id,
      title: words.title,
      sub: words.sub,
      pos: finite(t),
      dur,
      live,
      buf: finite(buf),
      paused: v.paused,
      wait: !v.paused && (v.readyState < 3 || v.seeking),
      ended: v.ended,
      rate: v.playbackRate,
      h: v.videoHeight,
      can: { seek: !live && !!dur },
      cc: captions(v, r),
      art: artwork(),
      focus: field.focus,
      focusn: field.focusn,
      _staged: s,
      _videos: all.length,
    };
  };

  const seek = (v, to) => {
    const r = record(v);
    const { base, dur } = length(v, r);
    const was = !v.paused;
    v.currentTime = base + Math.max(0, dur ? Math.min(to, dur - 1) : to);
    // A big seek can leave the video with only its metadata, which a play loads again (Firefox's
    // Prime Video wrapper).
    if (v.readyState < 2) v.play().then(() => was || v.pause(), () => {});
    return true;
  };

  const close = () => {
    for (const el of document.querySelectorAll('button, [role=button], a')) {
      const name = clip(el.getAttribute('aria-label') || el.textContent);
      if (!CLOSE.test(name) || !el.checkVisibility()) continue;
      const b = el.getBoundingClientRect();
      if (b.width > 0 && b.height > 0) return [b.left + b.width / 2, b.top + b.height / 2];
    }
    return null;
  };

  const v = verb === 'state' || verb === 'stage' || verb === 'lift' || verb === 'leave' ? null : film();
  if (!v && ['play', 'pause', 'seek', 'skip', 'cc'].includes(verb)) return null;
  switch (verb) {
    case 'state':
      return state();
    case 'stage':
      return stage(arg);
    case 'lift':
      g.foot = arg > 0 ? arg / devicePixelRatio : 0;
      return lift();
    case 'play':
      // (a film waiting for its data plays only once it comes: half a second is enough to tell)
      return Promise.race([v.play().then(() => true, () => false), new Promise((done) => setTimeout(() => done(!v.paused), 500))]);
    case 'pause':
      return (v.pause(), v.paused);
    case 'seek':
      return seek(v, arg);
    case 'skip':
      return seek(v, v.currentTime - length(v, record(v)).base + arg);
    case 'cc':
      return cc(v, arg);
    case 'leave': {
      const watching = /^\/watch\//.test(location.pathname);
      if (arg === 'history') {
        const f = film();
        if (!f || !record(f).back || history.length < 2) return false;
        history.back();
        return true;
      }
      if (arg === 'netflix' && watching) history.length > 1 ? history.back() : location.assign('/browse');
      else if (arg === 'browse' && watching) location.assign('/browse');
      else return arg === 'close' ? close() : false;
      return true;
    }
  }
  return null;
}
