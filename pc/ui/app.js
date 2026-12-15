'use strict';

const query = new URLSearchParams(location.search);
const state = {
  mode: query.get('mode') || 'app',
  page: query.get('page') || 'home',
  hello: null,
  status: null,
  code: null,
  copied: false,
  unlinked: null,
  games: null,
  signed: {},
  settings: null,
  checked: null,
  installing: false,
  logs: null,
  flow: null,
};

const send = (message) => window.ipc && window.ipc.postMessage(JSON.stringify(message));

const GLYPHS = {
  home: 'M224,120v96a8,8,0,0,1-8,8H160a8,8,0,0,1-8-8V164a4,4,0,0,0-4-4H108a4,4,0,0,0-4,4v52a8,8,0,0,1-8,8H40a8,8,0,0,1-8-8V120a16,16,0,0,1,4.69-11.31l80-80a16,16,0,0,1,22.62,0l80,80A16,16,0,0,1,224,120Z',
  car: 'M240,112H211.31L168,68.69A15.86,15.86,0,0,0,156.69,64H44.28A16,16,0,0,0,31,71.12L1.34,115.56A8.07,8.07,0,0,0,0,120v48a16,16,0,0,0,16,16H33a32,32,0,0,0,62,0h66a32,32,0,0,0,62,0h17a16,16,0,0,0,16-16V128A16,16,0,0,0,240,112ZM44.28,80H156.69l32,32H23ZM64,192a16,16,0,1,1,16-16A16,16,0,0,1,64,192Zm128,0a16,16,0,1,1,16-16A16,16,0,0,1,192,192Z',
  media: 'M168,224a8,8,0,0,1-8,8H96a8,8,0,0,1,0-16h64A8,8,0,0,1,168,224ZM232,64V176a24,24,0,0,1-24,24H48a24,24,0,0,1-24-24V64A24,24,0,0,1,48,40H208A24,24,0,0,1,232,64Zm-68,56a8,8,0,0,0-3.41-6.55l-40-28A8,8,0,0,0,108,92v56a8,8,0,0,0,12.59,6.55l40-28A8,8,0,0,0,164,120Z',
  games: 'M247.44,173.75a.68.68,0,0,0,0-.14L231.05,89.44c0-.06,0-.12,0-.18A60.08,60.08,0,0,0,172,40H83.89a59.88,59.88,0,0,0-59,49.52L8.58,173.61a.68.68,0,0,0,0,.14,36,36,0,0,0,60.9,31.71l.35-.37L109.52,160h37l39.71,45.09c.11.13.23.25.35.37A36.08,36.08,0,0,0,212,216a36,36,0,0,0,35.43-42.25ZM104,112H96v8a8,8,0,0,1-16,0v-8H72a8,8,0,0,1,0-16h8V88a8,8,0,0,1,16,0v8h8a8,8,0,0,1,0,16Zm40-8a8,8,0,0,1,8-8h24a8,8,0,0,1,0,16H152A8,8,0,0,1,144,104Zm84.37,87.47a19.84,19.84,0,0,1-12.9,8.23A20.09,20.09,0,0,1,198,194.31L167.8,160H172a60,60,0,0,0,51-28.38l8.74,45A19.82,19.82,0,0,1,228.37,191.47Z',
  gear: 'M237.94,107.21a8,8,0,0,0-3.89-5.4l-29.83-17-.12-33.62a8,8,0,0,0-2.83-6.08,111.91,111.91,0,0,0-36.72-20.67,8,8,0,0,0-6.46.59L128,41.85,97.88,25a8,8,0,0,0-6.47-.6A111.92,111.92,0,0,0,54.73,45.15a8,8,0,0,0-2.83,6.07l-.15,33.65-29.83,17a8,8,0,0,0-3.89,5.4,106.47,106.47,0,0,0,0,41.56,8,8,0,0,0,3.89,5.4l29.83,17,.12,33.63a8,8,0,0,0,2.83,6.08,111.91,111.91,0,0,0,36.72,20.67,8,8,0,0,0,6.46-.59L128,214.15,158.12,231a7.91,7.91,0,0,0,3.9,1,8.09,8.09,0,0,0,2.57-.42,112.1,112.1,0,0,0,36.68-20.73,8,8,0,0,0,2.83-6.07l.15-33.65,29.83-17a8,8,0,0,0,3.89-5.4A106.47,106.47,0,0,0,237.94,107.21ZM128,168a40,40,0,1,1,40-40A40,40,0,0,1,128,168Z',
  help: 'M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Zm0,168a12,12,0,1,1,12-12A12,12,0,0,1,128,192Zm8-48.72V144a8,8,0,0,1-16,0v-8a8,8,0,0,1,8-8c13.23,0,24-9,24-20s-10.77-20-24-20-24,9-24,20v4a8,8,0,0,1-16,0v-4c0-19.85,17.94-36,40-36s40,16.15,40,36C168,125.38,154.24,139.93,136,143.28Z',
  pc: 'M120,76V188a4,4,0,0,1-4,4H96v16h15.73a8.18,8.18,0,0,1,8.25,7.47,8,8,0,0,1-8,8.53H64.27A8.18,8.18,0,0,1,56,216.53,8,8,0,0,1,64,208H80V192H32A24,24,0,0,1,8,168V96A24,24,0,0,1,32,72h84A4,4,0,0,1,120,76ZM248,48V208a16,16,0,0,1-16,16H152a16,16,0,0,1-16-16V48a16,16,0,0,1,16-16h80A16,16,0,0,1,248,48ZM203.9,181.57a12,12,0,1,0-10.34,10.33A12,12,0,0,0,203.9,181.57ZM224,103.47A8.18,8.18,0,0,0,215.73,96H168.27a8.18,8.18,0,0,0-8.25,7.47,8,8,0,0,0,8,8.53h48A8,8,0,0,0,224,103.47Zm0-32A8.18,8.18,0,0,0,215.73,64H168.27A8.18,8.18,0,0,0,160,71.47,8,8,0,0,0,168,80h48A8,8,0,0,0,224,71.47Z',
  check: 'M232.49,80.49l-128,128a12,12,0,0,1-17,0l-56-56a12,12,0,1,1,17-17L96,183,215.51,63.51a12,12,0,0,1,17,17Z',
  copy: 'M216,28H88A12,12,0,0,0,76,40V76H40A12,12,0,0,0,28,88V216a12,12,0,0,0,12,12H168a12,12,0,0,0,12-12V180h36a12,12,0,0,0,12-12V40A12,12,0,0,0,216,28ZM156,204H52V100H156Zm48-48H180V88a12,12,0,0,0-12-12H100V52H204Z',
  refresh: 'M244,56v48a12,12,0,0,1-12,12H184a12,12,0,1,1,0-24H201.1l-19-17.38c-.13-.12-.26-.24-.38-.37A76,76,0,1,0,127,204h1a75.53,75.53,0,0,0,52.15-20.72,12,12,0,0,1,16.49,17.45A99.45,99.45,0,0,1,128,228h-1.37A100,100,0,1,1,198.51,57.06L220,76.72V56a12,12,0,0,1,24,0Z',
  alert: 'M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Zm-8,56a8,8,0,0,1,16,0v56a8,8,0,0,1-16,0Zm8,104a12,12,0,1,1,12-12A12,12,0,0,1,128,184Z',
  wrench: 'M232,96a72,72,0,0,1-100.94,66L79,222.22c-.12.14-.26.29-.39.42a32,32,0,0,1-45.26-45.26c.14-.13.28-.27.43-.39L94,124.94a72.07,72.07,0,0,1,83.54-98.78,8,8,0,0,1,3.93,13.19L144,80l5.66,26.35L176,112l40.65-37.52a8,8,0,0,1,13.19,3.93A72.6,72.6,0,0,1,232,96Z',
  external: 'M228,104a12,12,0,0,1-24,0V69l-59.51,59.51a12,12,0,0,1-17-17L187,52H152a12,12,0,0,1,0-24h64a12,12,0,0,1,12,12Zm-44,24a12,12,0,0,0-12,12v64H52V84h64a12,12,0,0,0,0-24H48A20,20,0,0,0,28,80V208a20,20,0,0,0,20,20H176a20,20,0,0,0,20-20V140A12,12,0,0,0,184,128Z',
};

const LOGOS = {
  netflix: [1.14, 3.7],
  youtubetv: [0.98, 5.611],
  hulu: [1.15, 3.034],
  disneyplus: [2.08, 1.843],
  hbomax: [0.87, 6.303],
  primevideo: [1.74, 3.256],
  peacock: [1.2, 4.018],
  paramountplus: [1.6, 4.341],
  crunchyroll: [1.1, 6.211],
  appletv: [1.27, 2.043],
  twitch: [1.13, 3],
  spotify: [1.58, 3.334],
};

const PAGES = [
  ['home', 'Home', 'home'],
  ['cars', 'Cars', 'car'],
  ['apps', 'Apps', 'media'],
  ['games', 'Games', 'games'],
  null,
  ['settings', 'Settings', 'gear'],
  ['help', 'Help', 'help'],
];

function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props || {})) {
    if (value == null || value === false) continue;
    if (key === 'class') el.className = value;
    else if (key.startsWith('on')) el.addEventListener(key.slice(2), value);
    else el.setAttribute(key, value === true ? '' : value);
  }
  for (const kid of kids.flat()) if (kid != null && kid !== false) el.append(kid);
  return el;
}

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 256 256');
  svg.setAttribute('class', 'icon');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', GLYPHS[name]);
  svg.append(path);
  return svg;
}

function button(label, kind, onclick, o = {}) {
  const cls = ['btn', kind, o.small && 'small', o.waiting && 'waiting'].filter(Boolean).join(' ');
  return h('button', { class: cls, type: 'button', onclick, disabled: o.disabled || o.waiting, 'data-k': o.k || label, 'aria-busy': o.waiting && 'true' }, o.icon && icon(o.icon), label);
}

function toggle(label, on, change) {
  return h('button', { class: 'switch', type: 'button', role: 'switch', 'aria-label': label, 'aria-checked': String(!!on), disabled: on == null, 'data-k': label, onclick: () => change(!on) });
}

function row(title, detail, ...controls) {
  return h('div', { class: 'row' }, h('div', { class: 'what' }, h('b', {}, title), detail && h('span', {}, detail)), ...controls);
}

const page = (...kids) => h('div', { class: 'page' }, ...kids);
const head = (title, lede, extra) => h('header', { class: 'head' }, h('div', { class: 'line' }, h('h1', {}, title), extra), lede && h('p', {}, lede));
const card = (cls, ...kids) => h('section', { class: 'card ' + cls }, ...kids);
const note = (glyph, text) => h('p', { class: 'note' }, icon(glyph), h('span', {}, text));

function go(to) {
  state.page = to;
  if (to === 'cars' && (!state.code || state.code.error)) askCode();
  if (to === 'games') askGames();
  if (to === 'help') state.checked = null;
  render();
  document.getElementById('main').scrollTop = 0;
}

function askCode() {
  state.code = 'waiting';
  state.copied = false;
  send({ do: 'code' });
}

function askGames() {
  if (state.games !== 'waiting') state.games = state.games && state.games.games ? state.games : 'waiting';
  send({ do: 'games' });
}

function ask(what) {
  send({ do: 'ask', ask: what });
}

function copy(code) {
  send({ do: 'copy', text: code });
}

function openUrl(url) {
  send({ do: 'open', url });
}

function displayName(app) {
  const game = state.games && state.games.games && state.games.games.find((g) => g.app === app);
  if (game) return game.name;
  if (app === 'Steam Big Picture') return 'Steam';
  return app.replace(/ \((Gigaplay|Steam|Epic|Xbox)\)$/, '');
}

function logo(id) {
  const [factor, ratio] = LOGOS[id];
  let height = Math.min(20 * factor, 44);
  const width = height * (9 / 16) * ratio;
  if (width > 64) height *= 64 / width;
  const img = h('img', { src: `marks/${id}.svg`, alt: '', class: 'logo' });
  img.style.height = height + '%';
  return img;
}

function media(app) {
  const name = displayName(app);
  const service = state.hello && state.hello.apps.find((a) => a.name === name);
  if (service) return h('div', { class: 'media' }, logo(service.id));
  const game = state.games && state.games.games && state.games.games.find((g) => g.app === app);
  if (game && game.art) return h('div', { class: 'media' }, h('img', { class: 'art', src: game.art, alt: '' }));
  return h('div', { class: 'media' }, icon(app === 'Desktop' ? 'pc' : 'games'));
}

function pill(s) {
  const tone = { ready: 'good', streaming: 'good', connecting: 'busy', repair: 'attention' }[s.state] || 'quiet';
  return h('span', { class: 'pill' }, tone === 'attention' ? icon('alert') : h('span', { class: 'dot ' + tone }), s.pill);
}

function act(choice) {
  if (choice.do === 'repair') send({ do: 'repair' });
  else ask(choice.do);
}

function home() {
  const s = state.status;
  const pc = (state.hello && state.hello.pc) || 'This PC';
  if (!s || s.service === 'waiting') {
    return page(head(pc, null, pill({ state: 'checking', pill: 'Checking' })), card('hero', h('div', { class: 'words' }, h('h2', {}, 'Checking this PC…'))));
  }
  const streaming = s.stream && s.stream !== 'none' && s.playing;
  const words = h(
    'div',
    { class: 'words' },
    streaming && h('p', { class: 'eyebrow' }, s.title),
    h('h2', {}, streaming ? displayName(s.playing) : s.title),
    h('p', { class: 'sub' }, s.text),
    (s.main || s.switch) &&
      h('div', { class: 'actions' }, s.main && button(s.main.label, 'white', () => act(s.main)), s.switch && button(s.switch.label, 'graphite', () => act(s.switch))),
  );
  const parts = card('hero', streaming && media(s.playing), words);
  const rows = s.rows.length
    ? card(
        'list facts',
        h('h3', { class: 'cardhead' }, 'This PC'),
        s.rows.map((r) => row(r.name, null, h('span', { class: 'value' }, r.tone === 'attention' ? icon('alert') : h('span', { class: 'dot ' + r.tone }), r.value))),
      )
    : null;
  const awake =
    s.awake != null &&
    card(
      'list',
      row('Keep this PC awake', 'So your car never finds it asleep.', toggle('Keep this PC awake', s.awake, (on) => {
        s.awake = on;
        ask(on ? 'awake_on' : 'awake_off');
        render();
      })),
    );
  const link = rows && card('list', row('Link a car', 'A code for a car that isn’t linked yet.', button('Link a car', 'graphite', () => go('cars'), { icon: 'car' })));
  return page(head(pc, null, pill(s)), parts, rows && h('div', { class: 'two' }, rows, h('div', { class: 'stack' }, awake, link)));
}

function codeBox(code, again) {
  if (code && code.error) {
    return h('div', { class: 'pad card' }, note('alert', code.error), h('div', { class: 'actions' }, button('Try again', 'white', again, { icon: 'refresh' })));
  }
  const ready = code && code.code;
  return h(
    'div',
    { class: 'code' },
    ready ? h('output', { 'aria-label': 'Link code' }, ready) : h('div', { class: 'still', 'aria-label': 'Getting a code' }),
    button(state.copied ? 'Copied' : 'Copy', 'graphite', () => copy(ready), { icon: state.copied ? 'check' : 'copy', disabled: !ready, k: 'copy' }),
  );
}

function cars() {
  const code = state.code === 'waiting' ? null : state.code;
  const u = state.unlinked;
  return page(
    head('Cars', 'Link a car to this PC, or unlink every car at once.'),
    card(
      'pad',
      h('h2', {}, 'Link a car'),
      h('ol', { class: 'steps' }, h('li', {}, 'In the car: gigaplay.app, then PC.'), h('li', {}, 'Type this code there. It expires in an hour.')),
      codeBox(code, askCode),
      h(
        'div',
        { class: 'foot' },
        h('p', { class: 'small' }, 'Your car stays linked after that.'),
        button('New code', 'graphite', askCode, { small: true, icon: 'refresh', waiting: state.code === 'waiting' }),
      ),
    ),
    card(
      'pad',
      h('h3', {}, 'Unlink all cars'),
      h('p', { class: 'sub' }, 'Every car linked to this PC needs a new code from it to connect again.'),
      h('div', { class: 'actions' }, button('Unlink all cars…', 'graphite', confirmUnlink, { waiting: u === 'waiting' })),
      u && u !== 'waiting' && h('p', { class: u.ok ? 'small' : 'note error', role: 'status' }, u.text),
    ),
  );
}

function confirmUnlink() {
  const layer = document.getElementById('layer');
  const back = document.activeElement;
  const close = () => {
    layer.replaceChildren();
    document.removeEventListener('keydown', keys);
    back && back.focus();
  };
  const cancel = button('Cancel', 'graphite', close);
  const sure = button('Unlink all cars', 'danger', () => {
    close();
    state.unlinked = 'waiting';
    send({ do: 'unlink_all' });
    render();
  });
  const keys = (e) => {
    if (e.key === 'Escape') close();
    if (e.key === 'Tab') {
      e.preventDefault();
      (document.activeElement === cancel ? sure : cancel).focus();
    }
  };
  document.addEventListener('keydown', keys);
  const dialog = h(
    'div',
    { class: 'dialog glass', role: 'alertdialog', 'aria-modal': 'true', 'aria-labelledby': 'unlink-title', 'aria-describedby': 'unlink-text' },
    h('h2', { id: 'unlink-title' }, 'Unlink every car?'),
    h('p', { id: 'unlink-text', class: 'sub' }, 'Each car linked to this PC needs a new code from this PC to connect again.'),
    h('div', { class: 'actions' }, cancel, sure),
  );
  layer.replaceChildren(h('div', { class: 'scrim', onclick: (e) => e.target === e.currentTarget && close() }, dialog));
  cancel.focus();
}

function apps() {
  const hello = state.hello;
  if (!hello) return page(head('Apps'));
  const tiles = hello.apps.map((app) => {
    const signed = state.signed[app.id];
    const said = signed === 'ok' ? 'Opened in Chrome. Close it when you’re done.' : signed && signed.error;
    return h(
      'div',
      { class: 'card tile' },
      h('div', { class: 'well' }, logo(app.id)),
      h(
        'div',
        { class: 'bar' },
        h('b', {}, app.name),
        button('Sign in', 'graphite', () => signIn(app.id), { small: true, waiting: signed === 'waiting', disabled: !hello.chrome, k: 'sign-' + app.id }),
      ),
      said && h('p', { class: 'said', role: 'status' }, said),
    );
  });
  return page(
    head('Apps', 'The services your car opens on this PC. Sign in to each one here, once: Gigaplay keeps the sign-ins for your car, in a Chrome of its own.'),
    !hello.chrome &&
      card(
        'pad',
        note('alert', 'Apps open in Google Chrome, which isn’t on this PC yet.'),
        h('div', { class: 'actions' }, button('Get Chrome', 'white', () => openUrl('https://www.google.com/chrome/'), { icon: 'external' })),
      ),
    h('div', { class: 'grid' }, tiles),
  );
}

function signIn(id) {
  state.signed[id] = 'waiting';
  send({ do: 'sign_in', app: id });
  render();
}

function gameTile(game) {
  const well = h('div', { class: 'well' });
  if (game.art) {
    const img = h('img', { src: game.art, alt: '', loading: 'lazy' });
    img.addEventListener('error', () => well.replaceChildren(icon('games')));
    well.append(img);
  } else well.append(icon(game.kind === 'desktop' ? 'pc' : 'games'));
  return h('div', { class: 'game' }, well, h('b', { title: game.name }, game.name));
}

function games() {
  const g = state.games;
  const top = head('Games', 'Your PC’s library, as your car shows it.');
  if (!g || g === 'waiting') {
    const still = Array.from({ length: 8 }, () => h('div', { class: 'game', 'aria-hidden': 'true' }, h('div', { class: 'well still-shape' }), h('div', { class: 'still-shape line' })));
    return page(top, h('div', { class: 'grid games' }, still));
  }
  if (g.error) {
    return page(top, card('empty', icon('alert'), h('h2', {}, 'Couldn’t read the games'), h('p', {}, g.error), button('Try again', 'white', askGames, { icon: 'refresh' })));
  }
  if (!g.games.length) {
    return page(top, card('empty', icon('games'), h('h2', {}, 'No games yet'), h('p', {}, 'They show here once your car has opened PC and found this PC’s library.')));
  }
  return page(top, h('div', { class: 'grid games' }, g.games.map(gameTile)));
}

function settings() {
  const s = state.status;
  const hello = state.hello || {};
  const err = state.settings && state.settings.error;
  return page(
    head('Settings'),
    card(
      'list',
      row('Install updates automatically', 'Updates install when no game is streaming.', toggle('Install updates automatically', s && s.auto_update, (on) => {
        s.auto_update = on;
        ask(on ? 'updates_on' : 'updates_off');
        render();
      })),
      row('Start with Windows', 'Puts Gigaplay by the clock when you sign in.', toggle('Start with Windows', hello.start_with_windows, (on) => {
        hello.start_with_windows = on;
        send({ do: 'start_with_windows', on });
        render();
      })),
    ),
    err && note('alert', err),
  );
}

function updateLine() {
  const c = state.checked;
  const s = state.status || {};
  if (c === 'waiting') return 'Checking…';
  if (c && c.error) return c.error;
  const found = (c && c.update) || s.update;
  const automatic = c ? c.auto_update : s.auto_update;
  if (found && state.installing) return `Installing version ${found}. Gigaplay restarts by itself.`;
  if (found) return automatic ? `Version ${found} installs by itself when no game is streaming.` : `Version ${found} is ready to install.`;
  if (c && !c.online) return 'This PC can’t reach Gigaplay right now, so it can’t check.';
  return c ? 'You have the latest version.' : 'Gigaplay for PC updates itself.';
}

function help() {
  const hello = state.hello || {};
  const s = state.status || {};
  const c = state.checked;
  const found = (c && c.update) || s.update;
  const automatic = c ? c.auto_update : s.auto_update;
  const logs = state.logs;
  return page(
    head('Help'),
    card(
      'list',
      row(
        `Version ${hello.version || ''}`,
        updateLine(),
        found &&
          !automatic &&
          button('Install now', 'white', () => {
            state.installing = true;
            ask('install_update');
            render();
          }, { disabled: state.installing }),
        button('Check for updates', 'graphite', () => {
          state.checked = 'waiting';
          send({ do: 'check_updates' });
          render();
        }, { waiting: c === 'waiting' }),
      ),
      row(
        'Logs',
        logs && logs.error ? logs.error : 'A copy of the latest log, ready to send to support.',
        button('Open logs', 'graphite', () => {
          state.logs = 'waiting';
          send({ do: 'open_logs' });
          render();
        }, { waiting: logs === 'waiting' }),
      ),
      row('Repair', 'Starts Gigaplay and Sunshine again and relinks this PC. Windows asks first.', button('Repair', 'graphite', () => send({ do: 'repair' }), { icon: 'wrench' })),
      row('Licenses', 'Gigaplay for PC is free software under the GNU GPL.', button('View', 'graphite', () => send({ do: 'licenses' }))),
    ),
    h('p', { class: 'small' }, button('gigaplay.app', 'graphite', () => openUrl('https://gigaplay.app/'), { small: true, icon: 'external' })),
  );
}

const RENDER = { home, cars, apps, games, settings, help };

function renderNav() {
  const nav = document.getElementById('nav');
  nav.replaceChildren(
    ...PAGES.map((p) =>
      p
        ? h('button', { class: 'nav-item', type: 'button', 'aria-current': state.page === p[0] ? 'page' : null, 'data-k': 'nav-' + p[0], onclick: () => go(p[0]) }, icon(p[2]), p[1])
        : h('div', { class: 'nav-gap' }),
    ),
  );
  const s = state.status;
  const foot = document.getElementById('side-foot');
  foot.title = s ? s.pill : '';
  foot.replaceChildren(
    s && (s.state === 'repair' ? icon('alert') : h('span', { class: 'dot ' + ({ ready: 'good', streaming: 'good', connecting: 'busy' }[s.state] || 'quiet') })),
    h('span', {}, (state.hello && state.hello.pc) || 'This PC'),
  );
}

function ambient() {
  const layer = document.querySelector('.ambient');
  const g = state.games;
  const art = state.page === 'games' && g && g.games && (g.games.find((x) => x.art) || {}).art;
  if (art && layer.dataset.art !== art) {
    layer.dataset.art = art;
    layer.replaceChildren(h('img', { src: art, alt: '' }));
  }
  layer.classList.toggle('on', !!art);
}

function renderApp() {
  document.getElementById('app').hidden = false;
  const keep = document.activeElement && document.activeElement.dataset.k;
  renderNav();
  document.getElementById('main').replaceChildren((RENDER[state.page] || home)());
  ambient();
  if (keep) {
    const again = document.querySelector(`[data-k="${CSS.escape(keep)}"]`);
    if (again) again.focus();
  }
}

function flowSteps(steps) {
  return card(
    'list progress',
    steps.map((s) =>
      h(
        'div',
        { class: 'row ' + s.mark },
        h('span', { class: 'mark ' + s.mark }, s.mark === 'done' && icon('check'), s.mark === 'active' && h('span', { class: 'spinner' })),
        h('div', { class: 'what' }, h('b', {}, s.name)),
      ),
    ),
  );
}

const badge = (glyph) => h('div', { class: 'badge' }, icon(glyph));
const grow = () => h('div', { class: 'grow' });

function flowParts() {
  const f = state.flow || { stage: state.mode === 'code' || state.mode === 'repair' ? 'working' : 'ready', steps: [] };
  const m = state.mode;
  const logs = (state.hello && state.hello.logs) || 'the logs folder';
  const close = () => send({ do: 'close' });
  const actions = (...keys) => h('div', { class: 'actions' }, ...keys);
  if (f.stage === 'failed') {
    return [
      badge('alert'),
      h('h1', {}, 'That didn’t work'),
      card('pad', h('p', { class: 'problem' }, f.error || '')),
      h('p', { class: 'small' }, `Details are in ${logs}.`),
      grow(),
      actions(button('Close', 'graphite', close), button('Try again', 'white', () => send({ do: m === 'code' ? 'code' : 'start' }), { icon: 'refresh' })),
    ];
  }
  if (m === 'install' && f.stage === 'ready') {
    return [
      h('h1', {}, 'Gigaplay for PC'),
      h('p', { class: 'sub' }, 'This PC’s games and apps, on your car’s screen.'),
      card(
        'list',
        [
          ['games', 'Games', 'Your Steam library, Epic and Xbox app games, or the whole desktop.'],
          ['media', 'Apps', 'Netflix, YouTube TV and more, opened on this PC.'],
          ['car', 'Your car', 'Linked with a code when setup ends.'],
        ].map(([glyph, title, text]) => h('div', { class: 'row' }, icon(glyph), h('div', { class: 'what' }, h('b', {}, title), h('span', {}, text)))),
      ),
      grow(),
      h('p', { class: 'small' }, 'Also installs Sunshine, the open-source streaming engine, and a controller driver.'),
      actions(button('Install', 'white', () => send({ do: 'start' }))),
    ];
  }
  if (m === 'uninstall' && f.stage === 'ready') {
    return [
      badge('pc'),
      h('h1', {}, 'Remove Gigaplay for PC?'),
      h('p', { class: 'sub' }, 'Your car won’t reach this PC’s games anymore. Sunshine stays installed; remove it from Windows’ installed apps if you don’t need it.'),
      grow(),
      actions(button('Cancel', 'graphite', close), button('Remove', 'danger', () => send({ do: 'start' }))),
    ];
  }
  if (m === 'code' || (m === 'install' && f.stage === 'done')) {
    const done = f.stage === 'done';
    return [
      h('h1', {}, m === 'install' ? 'Your PC is ready' : 'Your code'),
      h('p', { class: 'sub' }, done ? 'Type this code in your car.' : 'Getting a code for your car…'),
      codeBox(done ? { code: f.code } : null),
      h('p', { class: 'sub' }, 'In the car: gigaplay.app, then PC. Type it within an hour; your car stays linked after that.'),
      grow(),
      m === 'install'
        ? actions(button('Done', 'white', () => send({ do: 'finish' })))
        : actions(button('New code', 'graphite', () => send({ do: 'code' }), { icon: 'refresh', waiting: !done }), button('Done', 'white', close, { disabled: !done })),
    ];
  }
  if (f.stage === 'done') {
    const repaired = m === 'repair';
    return [
      badge(repaired ? 'wrench' : 'check'),
      h('h1', {}, repaired ? 'Gigaplay is repaired' : 'Gigaplay for PC is removed'),
      h('p', { class: 'sub' }, repaired ? 'It’s ready for your car.' : 'Thanks for playing.'),
      grow(),
      actions(button('Close', 'white', close)),
    ];
  }
  const [title, sub] = {
    install: ['Setting things up', 'About a minute. Keep this window open.'],
    uninstall: ['Removing Gigaplay', 'This takes a few seconds.'],
    repair: ['Repairing Gigaplay', 'About a minute. Keep this window open.'],
  }[m];
  return [h('h1', {}, title), h('p', { class: 'sub' }, sub), f.steps.length ? flowSteps(f.steps) : null];
}

function renderFlow() {
  const flow = document.getElementById('flow');
  flow.hidden = false;
  const keep = document.activeElement && document.activeElement.dataset.k;
  const brand = h('div', { class: 'brand' }, h('img', { src: 'mark.svg', alt: '', width: 28, height: 28 }), h('span', {}, 'Gigaplay'));
  flow.replaceChildren(page(brand, ...flowParts()));
  if (keep) {
    const again = flow.querySelector(`[data-k="${CSS.escape(keep)}"]`);
    if (again) again.focus();
  }
}

function render() {
  if (state.mode === 'app') renderApp();
  else renderFlow();
}

let copiedTimer = 0;

window.gigaplay = {
  receive(m) {
    switch (m.kind) {
      case 'hello':
        state.hello = m;
        break;
      case 'status':
        state.status = m;
        if (m.playing && !state.games) askGames();
        break;
      case 'code':
        state.code = m.error ? { error: m.error } : { code: m.code };
        break;
      case 'copied':
        state.copied = m.ok;
        clearTimeout(copiedTimer);
        copiedTimer = setTimeout(() => {
          state.copied = false;
          render();
        }, 2000);
        break;
      case 'unlinked':
        state.unlinked = m;
        break;
      case 'games':
        state.games = m;
        break;
      case 'signed_in':
        state.signed[m.app] = m.error ? { error: m.error } : 'ok';
        break;
      case 'settings':
        state.settings = m;
        if (state.hello) state.hello.start_with_windows = m.start_with_windows;
        break;
      case 'checked':
        state.checked = m;
        break;
      case 'logs':
        state.logs = m.ok ? null : m;
        break;
      case 'flow':
        state.flow = m;
        break;
      case 'go':
        if (m.page) go(m.page);
        break;
    }
    render();
  },
};

function start() {
  render();
  send({ do: 'ready' });
  if (state.mode === 'app') go(state.page);
}

if (!window.ipc && query.has('demo')) {
  const demo = document.createElement('script');
  demo.src = 'demo.js';
  demo.addEventListener('load', start);
  document.head.append(demo);
} else start();
