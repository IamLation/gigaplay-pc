'use strict';

const query = new URLSearchParams(location.search);
const OPENED = 'opened';
const LINKED = 'linked';
const MINUTE = 60e3;

function kept() {
  try {
    return JSON.parse(localStorage.getItem(OPENED)) || {};
  } catch {
    return {};
  }
}

const state = {
  mode: query.get('mode') || 'app',
  page: query.get('page') || 'apps',
  hello: null,
  status: null,
  win: null,
  services: null,
  signing: {},
  opened: {},
  checking: false,
  unsure: false,
  more: false,
  arming: null,
  cars: undefined,
  linked: null,
  justLinked: false,
  waited: false,
  awake: null,
  carApp: false,
  unlinking: null,
  code: null,
  copied: false,
  unlinked: null,
  games: null,
  settings: null,
  installing: false,
  logs: null,
  flow: null,
  menu: false,
  playing: false,
  pin: null,
  pinEdit: null,
  pinWait: false,
  pinError: null,
};

let pinDraft = { old: '', pin: '', again: '' };

const send = (message) => window.ipc && window.ipc.postMessage(JSON.stringify(message));

const GLYPHS = {
  car: 'M240,112H211.31L168,68.69A15.86,15.86,0,0,0,156.69,64H44.28A16,16,0,0,0,31,71.12L1.34,115.56A8.07,8.07,0,0,0,0,120v48a16,16,0,0,0,16,16H33a32,32,0,0,0,62,0h66a32,32,0,0,0,62,0h17a16,16,0,0,0,16-16V128A16,16,0,0,0,240,112ZM44.28,80H156.69l32,32H23ZM64,192a16,16,0,1,1,16-16A16,16,0,0,1,64,192Zm128,0a16,16,0,1,1,16-16A16,16,0,0,1,192,192Z',
  browser: 'M216,40H40A16,16,0,0,0,24,56V200a16,16,0,0,0,16,16H216a16,16,0,0,0,16-16V56A16,16,0,0,0,216,40Zm0,16V88H40V56Z',
  media: 'M168,224a8,8,0,0,1-8,8H96a8,8,0,0,1,0-16h64A8,8,0,0,1,168,224ZM232,64V176a24,24,0,0,1-24,24H48a24,24,0,0,1-24-24V64A24,24,0,0,1,48,40H208A24,24,0,0,1,232,64Zm-68,56a8,8,0,0,0-3.41-6.55l-40-28A8,8,0,0,0,108,92v56a8,8,0,0,0,12.59,6.55l40-28A8,8,0,0,0,164,120Z',
  games: 'M247.44,173.75a.68.68,0,0,0,0-.14L231.05,89.44c0-.06,0-.12,0-.18A60.08,60.08,0,0,0,172,40H83.89a59.88,59.88,0,0,0-59,49.52L8.58,173.61a.68.68,0,0,0,0,.14,36,36,0,0,0,60.9,31.71l.35-.37L109.52,160h37l39.71,45.09c.11.13.23.25.35.37A36.08,36.08,0,0,0,212,216a36,36,0,0,0,35.43-42.25ZM104,112H96v8a8,8,0,0,1-16,0v-8H72a8,8,0,0,1,0-16h8V88a8,8,0,0,1,16,0v8h8a8,8,0,0,1,0,16Zm40-8a8,8,0,0,1,8-8h24a8,8,0,0,1,0,16H152A8,8,0,0,1,144,104Zm84.37,87.47a19.84,19.84,0,0,1-12.9,8.23A20.09,20.09,0,0,1,198,194.31L167.8,160H172a60,60,0,0,0,51-28.38l8.74,45A19.82,19.82,0,0,1,228.37,191.47Z',
  gear: 'M237.94,107.21a8,8,0,0,0-3.89-5.4l-29.83-17-.12-33.62a8,8,0,0,0-2.83-6.08,111.91,111.91,0,0,0-36.72-20.67,8,8,0,0,0-6.46.59L128,41.85,97.88,25a8,8,0,0,0-6.47-.6A111.92,111.92,0,0,0,54.73,45.15a8,8,0,0,0-2.83,6.07l-.15,33.65-29.83,17a8,8,0,0,0-3.89,5.4,106.47,106.47,0,0,0,0,41.56,8,8,0,0,0,3.89,5.4l29.83,17,.12,33.63a8,8,0,0,0,2.83,6.08,111.91,111.91,0,0,0,36.72,20.67,8,8,0,0,0,6.46-.59L128,214.15,158.12,231a7.91,7.91,0,0,0,3.9,1,8.09,8.09,0,0,0,2.57-.42,112.1,112.1,0,0,0,36.68-20.73,8,8,0,0,0,2.83-6.07l.15-33.65,29.83-17a8,8,0,0,0,3.89-5.4A106.47,106.47,0,0,0,237.94,107.21ZM128,168a40,40,0,1,1,40-40A40,40,0,0,1,128,168Z',
  pc: 'M120,76V188a4,4,0,0,1-4,4H96v16h15.73a8.18,8.18,0,0,1,8.25,7.47,8,8,0,0,1-8,8.53H64.27A8.18,8.18,0,0,1,56,216.53,8,8,0,0,1,64,208H80V192H32A24,24,0,0,1,8,168V96A24,24,0,0,1,32,72h84A4,4,0,0,1,120,76ZM248,48V208a16,16,0,0,1-16,16H152a16,16,0,0,1-16-16V48a16,16,0,0,1,16-16h80A16,16,0,0,1,248,48ZM203.9,181.57a12,12,0,1,0-10.34,10.33A12,12,0,0,0,203.9,181.57ZM224,103.47A8.18,8.18,0,0,0,215.73,96H168.27a8.18,8.18,0,0,0-8.25,7.47,8,8,0,0,0,8,8.53h48A8,8,0,0,0,224,103.47Zm0-32A8.18,8.18,0,0,0,215.73,64H168.27A8.18,8.18,0,0,0,160,71.47,8,8,0,0,0,168,80h48A8,8,0,0,0,224,71.47Z',
  check: 'M232.49,80.49l-128,128a12,12,0,0,1-17,0l-56-56a12,12,0,1,1,17-17L96,183,215.51,63.51a12,12,0,0,1,17,17Z',
  copy: 'M216,28H88A12,12,0,0,0,76,40V76H40A12,12,0,0,0,28,88V216a12,12,0,0,0,12,12H168a12,12,0,0,0,12-12V180h36a12,12,0,0,0,12-12V40A12,12,0,0,0,216,28ZM156,204H52V100H156Zm48-48H180V88a12,12,0,0,0-12-12H100V52H204Z',
  refresh: 'M244,56v48a12,12,0,0,1-12,12H184a12,12,0,1,1,0-24H201.1l-19-17.38c-.13-.12-.26-.24-.38-.37A76,76,0,1,0,127,204h1a75.53,75.53,0,0,0,52.15-20.72,12,12,0,0,1,16.49,17.45A99.45,99.45,0,0,1,128,228h-1.37A100,100,0,1,1,198.51,57.06L220,76.72V56a12,12,0,0,1,24,0Z',
  alert: 'M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Zm-8,56a8,8,0,0,1,16,0v56a8,8,0,0,1-16,0Zm8,104a12,12,0,1,1,12-12A12,12,0,0,1,128,184Z',
  info: 'M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Zm-4,48a12,12,0,1,1-12,12A12,12,0,0,1,124,72Zm12,112a16,16,0,0,1-16-16V128a8,8,0,0,1,0-16,16,16,0,0,1,16,16v40a8,8,0,0,1,0,16Z',
  wrench: 'M232,96a72,72,0,0,1-100.94,66L79,222.22c-.12.14-.26.29-.39.42a32,32,0,0,1-45.26-45.26c.14-.13.28-.27.43-.39L94,124.94a72.07,72.07,0,0,1,83.54-98.78,8,8,0,0,1,3.93,13.19L144,80l5.66,26.35L176,112l40.65-37.52a8,8,0,0,1,13.19,3.93A72.6,72.6,0,0,1,232,96Z',
  external: 'M228,104a12,12,0,0,1-24,0V69l-59.51,59.51a12,12,0,0,1-17-17L187,52H152a12,12,0,0,1,0-24h64a12,12,0,0,1,12,12Zm-44,24a12,12,0,0,0-12,12v64H52V84h64a12,12,0,0,0,0-24H48A20,20,0,0,0,28,80V208a20,20,0,0,0,20,20H176a20,20,0,0,0,20-20V140A12,12,0,0,0,184,128Z',
  lock: 'M208,80H176V56a48,48,0,0,0-96,0V80H48A16,16,0,0,0,32,96V208a16,16,0,0,0,16,16H208a16,16,0,0,0,16-16V96A16,16,0,0,0,208,80ZM96,56a32,32,0,0,1,64,0V80H96Z',
  power: 'M116,128V48a12,12,0,0,1,24,0v80a12,12,0,0,1-24,0Zm66.55-82a12,12,0,0,0-13.1,20.1C191.41,80.37,204,103,204,128a76,76,0,0,1-152,0c0-25,12.59-47.63,34.55-61.95A12,12,0,0,0,73.45,46C44.56,64.78,28,94.69,28,128a100,100,0,0,0,200,0C228,94.69,211.44,64.78,182.55,46Z',
};

const CAPTION = {
  minimize: 'M0 5.5h10',
  maximize: 'M2 .5h6A1.5 1.5 0 0 1 9.5 2v6A1.5 1.5 0 0 1 8 9.5H2A1.5 1.5 0 0 1 .5 8V2A1.5 1.5 0 0 1 2 .5z',
  restore: 'M2 2.5h4A1.5 1.5 0 0 1 7.5 4v4A1.5 1.5 0 0 1 6 9.5H2A1.5 1.5 0 0 1 .5 8V4A1.5 1.5 0 0 1 2 2.5zM2.5.5H8A1.5 1.5 0 0 1 9.5 2v5.5',
  close: 'M.5.5l9 9m0-9-9 9',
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
  tubi: [1.15, 3.419],
  plutotv: [2.2, 1.343],
  espn: [1.05, 4.05],
  sling: [1.8, 1.849],
  fubo: [1.45, 2.476],
  instagram: [1.9, 1],
  tiktok: [1.45, 3.432],
  x: [1.5, 1.107],
  reddit: [1.25, 3.453],
  facebook: [1.9, 1],
};

const PAGES = [
  ['apps', 'Apps', 'media'],
  ['games', 'Games', 'games'],
  ['cars', 'Cars', 'car'],
  null,
  ['settings', 'Settings', 'gear'],
];

const USES = {
  apps: ['hello', 'services', 'signing', 'opened', 'checking', 'unsure', 'more', 'arming', 'linked', 'justLinked', 'waited', 'carApp'],
  games: ['games'],
  cars: ['cars', 'code', 'copied', 'unlinked', 'unlinking', 'arming', 'playing', 'pin', 'pinEdit', 'pinWait', 'pinError'],
  settings: ['hello', 'status', 'settings', 'installing', 'logs'],
};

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

function svg(viewBox, d, cls) {
  const el = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  el.setAttribute('viewBox', viewBox);
  el.setAttribute('class', cls);
  el.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', d);
  el.append(path);
  return el;
}

const icon = (name) => svg('0 0 256 256', GLYPHS[name], 'icon');

function button(label, kind, onclick, o = {}) {
  const cls = ['btn', kind, o.small && 'small', o.waiting && 'waiting'].filter(Boolean).join(' ');
  return h(
    'button',
    { class: cls, type: 'button', onclick, disabled: o.disabled || o.waiting, 'data-k': o.k || label, 'aria-busy': o.waiting && 'true', 'aria-label': o.label },
    o.icon && icon(o.icon),
    label,
  );
}

function round(glyph, label, onclick, o = {}) {
  return h('button', { class: 'btn round' + (o.waiting ? ' waiting' : ''), type: 'button', onclick, disabled: o.waiting, 'aria-label': label, title: label, 'data-k': label }, icon(glyph));
}

function toggle(label, on, change) {
  return h('button', { class: 'switch', type: 'button', role: 'switch', 'aria-label': label, 'aria-checked': String(!!on), disabled: on == null, 'data-k': label, onclick: () => change(!on) });
}

function row(title, detail, ...controls) {
  return h('div', { class: 'row' }, h('div', { class: 'what' }, h('b', {}, title), detail && h('span', {}, detail)), h('div', { class: 'controls' }, ...controls));
}

const page = (...kids) => h('div', { class: 'page' }, ...kids);
const head = (title, lede) => h('header', { class: 'head' }, h('h1', {}, title), lede && h('p', {}, lede));
const section = (title, extra, ...kids) => h('section', { class: 'section' }, h('div', { class: 'section-head' }, h('h2', {}, title), extra), ...kids);
const note = (glyph, text) => h('p', { class: 'note' }, icon(glyph), h('span', {}, text));
const dot = (tone) => h('span', { class: 'dot ' + tone });

function go(to) {
  if (!USES[to]) return;
  const moved = state.page !== to;
  state.page = to;
  state.arming = null;
  state.menu = false;
  if (to === 'apps') {
    askServices();
    askCars();
  }
  if (to === 'cars') askCars();
  if (codeShows()) freshCode();
  if (to === 'games') askGames();
  render(moved);
  if (moved) document.getElementById('scroll').scrollTop = 0;
}

const chromeOpen = () => Object.values(state.opened).includes('open');

function askServices() {
  for (const id of Object.keys(state.signing)) if (state.signing[id].error) delete state.signing[id];
  if (!chromeOpen()) send({ do: 'services' });
}

function mark(id, as) {
  state.opened[id] = as;
  localStorage.setItem(OPENED, JSON.stringify(state.opened));
}

function askCars() {
  if (state.cars === undefined || (state.cars && state.cars.error)) state.cars = 'waiting';
  send({ do: 'cars' });
  render();
}

function askCode() {
  if (state.code === 'waiting') return;
  state.code = 'waiting';
  state.copied = false;
  send({ do: 'code' });
  render();
}

function freshCode() {
  const c = state.code;
  if (!c || c.error || Date.now() - c.at > 30 * MINUTE) askCode();
}

const firstPage = () => state.linked === false || (state.linked && state.justLinked);
const codeShows = () => state.page === 'cars' || (state.page === 'apps' && state.linked === false);

function heardCars(list) {
  state.cars = list;
  if (!Array.isArray(list)) {
    // The server didn't answer. A PC that had a car keeps its Apps page.
    if (!list || localStorage.getItem(LINKED)) state.waited = true;
    return;
  }
  const linked = list.length > 0;
  if (linked) localStorage.setItem(LINKED, '1');
  else localStorage.removeItem(LINKED);
  const before = state.linked;
  if (linked && before === false) {
    state.justLinked = true;
    say('Your car is linked. Tap an app there. Leave this PC on.');
  }
  if (!linked) state.justLinked = false;
  state.linked = linked;
  if (!linked && before !== false && codeShows()) freshCode();
}

function tick() {
  if (document.hidden) return;
  if (state.hello && !state.hello.chrome) send({ do: 'chrome' });
  if (!state.linked && (state.page === 'apps' || state.page === 'cars')) send({ do: 'cars' });
  // The server takes 30 codes an hour from a PC.
  const c = state.code;
  if (codeShows() && c && Date.now() - c.at > (c.error ? 5 : 59.5) * MINUTE) askCode();
}

const say = (text) => (document.getElementById('said').textContent = text);

function askGames() {
  if (state.games !== 'waiting') state.games = state.games && state.games.games ? state.games : 'waiting';
  send({ do: 'games' });
  render();
}

const ask = (what) => send({ do: 'ask', ask: what });
const openUrl = (url) => send({ do: 'open', url });

let armTimer = 0;
function arm(key) {
  state.arming = key;
  clearTimeout(armTimer);
  armTimer = setTimeout(() => {
    state.arming = null;
    render();
  }, 5000);
  render();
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
  const img = h('img', { src: `marks/${id}.svg`, alt: '', class: 'logo', draggable: 'false' });
  img.style.height = height + '%';
  return img;
}

function art(src, fallback) {
  const img = h('img', { src, alt: '', class: 'art', draggable: 'false' });
  img.addEventListener('error', () => img.replaceWith(icon(fallback)));
  return img;
}

function thumb(app) {
  const name = displayName(app);
  const service = state.hello && state.hello.apps.find((a) => a.name === name);
  const game = state.games && state.games.games && state.games.games.find((g) => g.app === app);
  const fill = service ? logo(service.id) : game && game.art ? art(game.art, 'games') : icon(app === 'Desktop' ? 'pc' : 'games');
  return h('span', { class: 'thumb' }, fill);
}

const TONES = { ready: 'good', streaming: 'good', connecting: 'busy' };

function pill(s) {
  return h('span', { class: 'pill', title: s.pill }, s.state === 'repair' ? icon('alert') : dot(TONES[s.state] || 'quiet'), h('span', { class: 'pill-word' }, s.pill));
}

function act(choice) {
  state.menu = false;
  if (choice.do === 'repair') send({ do: 'repair' });
  else ask(choice.do);
  render();
}

function strip() {
  const s = state.status;
  if (!s || s.service === 'waiting') return null;
  if (s.stream && s.stream !== 'none' && s.playing) {
    return h(
      'div',
      { class: 'strip', role: 'status' },
      thumb(s.playing),
      h('div', { class: 'what' }, h('b', {}, displayName(s.playing)), h('span', {}, s.title)),
      s.main && button(s.main.label, 'graphite', () => act(s.main), { small: true }),
    );
  }
  if (!s.main) return s.offer_pin && !state.justLinked ? pinOffer() : null;
  return h(
    'div',
    { class: 'strip', role: 'status' },
    h('span', { class: 'thumb glyph' }, icon(s.state === 'repair' ? 'alert' : 'power')),
    h('div', { class: 'what' }, h('b', {}, s.title), h('span', {}, s.text)),
    button(s.main.label, 'white', () => act(s.main), { small: true }),
  );
}

function pinOffer() {
  const answer = (set) => {
    state.status.offer_pin = false;
    send({ do: 'pin_offered' });
    if (!set) return render();
    go('cars');
    editPin('set');
  };
  return h(
    'div',
    { class: 'strip', role: 'status' },
    h('span', { class: 'thumb glyph' }, icon('lock')),
    h('div', { class: 'what' }, h('b', {}, 'Your car is linked. Want a PIN?'), h('span', {}, 'With one, your car asks for it before it plays here.')),
    button('Not now', 'ghost', () => answer(false), { small: true }),
    button('Set a PIN', 'white', () => answer(true), { small: true, k: 'offer-set' }),
  );
}

function appTile(app) {
  const { id, name } = app;
  const chrome = state.hello.chrome;
  const known = state.services ? state.services[id] || 'unknown' : 'checking';
  const doing = state.signing[id];
  const was = state.opened[id];
  const open = was === 'open';
  const armed = state.arming === 'out:' + id;
  const o = { small: true, k: 'key-' + id };
  const canOpen = chrome && !state.carApp && !open && typeof doing !== 'string';
  const again = known === 'in' ? { 'aria-label': `Open ${name} in Chrome`, 'data-k': 'open-' + id } : { tabindex: '-1', 'aria-hidden': 'true' };
  let key = null;
  let line = null;
  if (doing === 'leaving') key = button('Sign out', 'red', null, { ...o, waiting: true });
  else if (open) line = h('p', { class: 'meta' }, 'Close Chrome when you’re signed in.');
  else if (known === 'in') {
    line = h('p', { class: 'meta signed' }, icon('check'), 'Signed in');
    key = armed
      ? button('Yes, sign out', 'danger', () => signOut(id), { ...o, label: `Sign out of ${name} on this PC` })
      : button('Sign out', 'red', () => arm('out:' + id), { ...o, disabled: !canOpen || chromeOpen(), label: `Sign out of ${name}` });
  } else if (known === 'checking' && was) line = h('p', { class: 'meta' }, 'Checking…');
  else {
    key = button('Sign in', 'graphite', () => signIn(id), { ...o, disabled: !chrome || state.carApp, waiting: doing === 'waiting', label: `Sign in to ${name}` });
    if (was && known === 'hidden') line = h('p', { class: 'meta' }, 'Signed in? It’s kept for your car.');
    else if (was && state.checking) line = h('p', { class: 'meta' }, 'Checking…');
    else if (was && known === 'out' && !state.unsure) line = h('p', { class: 'meta' }, 'Not signed in');
  }
  if (doing && doing.error) line = h('p', { class: 'meta error' }, doing.error);
  if (line) line.classList.add('tile-line');
  return h(
    'div',
    { class: 'tile' },
    h('button', { class: 'well', type: 'button', onclick: () => signIn(id), disabled: !canOpen, ...again }, logo(id)),
    h('div', { class: 'tile-foot' }, h('b', { title: name }, name), key),
    line,
  );
}

const CAR_APP = 'Your car is using Chrome.';
const getChrome = (o) => button('Get Chrome', 'white', () => openUrl('https://www.google.com/chrome/'), { icon: 'external', ...o });
const tiles = (list) => h('div', { class: 'tiles' }, list.map(appTile));

function apps() {
  const hello = state.hello;
  if (!hello || (state.linked === null && !state.waited)) {
    const still = Array.from({ length: 6 }, () => h('div', { class: 'well still' }));
    return page(h('div', { class: 'tiles late', 'aria-busy': 'true' }, still));
  }
  if (firstPage()) return signIns(hello);
  return page(
    head('Apps', state.carApp ? CAR_APP : 'Sign in here, not in the car. Your car then opens them signed in.'),
    !hello.chrome && h('div', { class: 'banner' }, icon('alert'), h('p', {}, 'Apps open in Google Chrome, which isn’t on this PC yet.'), getChrome({ small: true })),
    tiles(hello.apps.filter((app) => !app.more)),
    section('More apps', null, tiles(hello.apps.filter((app) => app.more))),
  );
}

function step(number, title, text, ...more) {
  const ring = number ? h('span', { class: 'ring', 'aria-hidden': 'true' }, number) : h('span', { class: 'ring done' }, icon('check'));
  return h('div', { class: 'step' }, ring, h('div', { class: 'step-what' }, h('h1', {}, title), h('p', {}, text)), ...more);
}

function signIns(hello) {
  const view = hello.chrome
    ? page(
        step('1', 'Sign in to your apps', state.carApp ? CAR_APP : 'Do it here, not in the car.', !state.more && button('More apps', 'ghost', moreApps, { small: true })),
        tiles(state.more ? hello.apps : hello.apps.slice(0, 6)),
      )
    : page(step('1', 'Get Google Chrome', 'Your apps open in it. Install it, then come back here.'), h('div', { class: 'under' }, getChrome()));
  view.classList.add('one');
  return view;
}

function moreApps() {
  state.more = true;
  render();
  const next = document.querySelectorAll('.tile')[6];
  next.scrollIntoView({ block: 'nearest' });
  (next.querySelector('.btn') || next).focus();
}

function typeCode() {
  const keep = h(
    'div',
    { class: 'awake-key' },
    h('b', {}, 'Keep this PC awake'),
    toggle('Keep this PC awake', state.awake, keepAwake),
  );
  if (state.linked) return [step(null, 'Your car is linked', 'Tap an app there. Leave this PC on.', keep)];
  const code = state.code;
  const failed = code && code.error;
  return [
    step(
      '2',
      'Type this code in your car',
      failed || 'Open gigaplay.app there and tap PC.',
      failed ? button('Try again', 'graphite', askCode, { icon: 'refresh' }) : codeText(code && code.code),
    ),
    h('div', { class: 'awake' }, h('p', {}, 'Leave this PC on and logged in. Your apps and games run here.'), keep),
  ];
}

function keepAwake(on) {
  state.status.awake = state.awake = on;
  ask(on ? 'awake_on' : 'awake_off');
  render();
}

function signIn(id) {
  state.signing[id] = 'waiting';
  state.arming = null;
  send({ do: 'sign_in', app: id });
  render();
}

function signOut(id) {
  state.signing[id] = 'leaving';
  state.arming = null;
  mark(id, undefined);
  send({ do: 'sign_out', app: id });
  render();
}

const DAY = 864e5;
const midnight = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();

function date(iso) {
  const ymd = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  return ymd ? new Date(+ymd[1], ymd[2] - 1, +ymd[3]) : new Date(iso);
}

function day(iso) {
  const d = date(iso);
  const year = d.getFullYear() === new Date().getFullYear() ? undefined : 'numeric';
  return d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year });
}

function used(iso) {
  if (!iso) return 'Not used yet';
  const days = Math.round((midnight(new Date()) - midnight(date(iso))) / DAY);
  if (days <= 0) return 'Used today';
  if (days === 1) return 'Used yesterday';
  return 'Used ' + day(iso);
}

function carRow(car) {
  const armed = state.arming === 'car:' + car.id;
  const name = car.id === 'older' ? 'Cars linked earlier' : car.label || 'Car';
  const browser = car.label && !/tesla/i.test(car.label);
  return h(
    'li',
    { class: 'row car' },
    h('span', { class: 'glyph' }, icon(browser ? 'browser' : 'car')),
    h('div', { class: 'what' }, h('b', {}, name), h('span', {}, car.linked ? `Linked ${day(car.linked)} · ${used(car.used)}` : used(car.used))),
    armed
      ? button('Yes, unlink', 'danger', () => unlink(car.id), { small: true, k: 'unlink-' + car.id, label: 'Unlink ' + name })
      : button('Unlink', 'graphite', () => arm('car:' + car.id), { small: true, k: 'unlink-' + car.id, waiting: state.unlinking === car.id, label: 'Unlink ' + name }),
  );
}

function unlink(id) {
  state.unlinking = id;
  state.arming = null;
  send({ do: 'unlink', id });
  render();
}

function carList() {
  const list = state.cars;
  if (!list || list === 'waiting') {
    if (list === null) return h('div', { class: 'quiet-line' }, h('span', { class: 'glyph' }, icon('info')), h('p', {}, 'Linked cars show here after an update.'));
    const still = () =>
      h(
        'li',
        { class: 'row car', 'aria-hidden': 'true' },
        h('span', { class: 'glyph still' }),
        h('div', { class: 'what' }, h('span', { class: 'still line' }), h('span', { class: 'still line short' })),
      );
    return h('ul', { class: 'rows', 'aria-busy': 'true' }, still(), still());
  }
  const quiet = (glyph, ...kids) => h('div', { class: 'quiet-line' }, h('span', { class: 'glyph' }, icon(glyph)), ...kids);
  if (list.error) return quiet('alert', h('p', {}, list.error), button('Try again', 'graphite', askCars, { small: true, icon: 'refresh' }));
  if (!list.length) return quiet('car', h('div', {}, h('b', {}, 'No cars yet'), h('p', {}, 'Link one with the code below.')));
  return h('ul', { class: 'rows' }, list.map(carRow));
}

function codeText(code) {
  if (!code) return h('span', { class: 'code still', role: 'img', 'aria-label': 'Getting a code' });
  return h('output', { class: 'code', 'aria-label': 'Link code ' + code.replace('-', '').split('').join(' ') }, code.split('-').map((half) => h('span', {}, half)));
}

function codeBlock(code, again) {
  if (code && code.error) return h('div', { class: 'code-error' }, note('alert', code.error), again && button('Try again', 'graphite', again, { small: true, icon: 'refresh' }));
  const ready = code && code.code;
  return h(
    'div',
    { class: 'code-row' },
    codeText(ready),
    button(state.copied ? 'Copied' : 'Copy', 'graphite', () => send({ do: 'copy', text: ready }), { icon: state.copied ? 'check' : 'copy', disabled: !ready, k: 'copy' }),
    again && round('refresh', 'New code', again, { waiting: state.code === 'waiting' }),
  );
}

function cars() {
  const code = state.code === 'waiting' ? null : state.code;
  const list = state.cars;
  const u = state.unlinked;
  const some = list === null || (Array.isArray(list) && list.length > 0);
  return page(
    head('Cars', 'The cars that reach this PC, and a code to link another.'),
    section(
      'Linked',
      some && button('Unlink all…', 'ghost', confirmUnlink, { small: true, waiting: u === 'waiting' }),
      carList(),
      u && u !== 'waiting' && h('p', { class: u.ok ? 'meta' : 'note error', role: 'status' }, u.text),
    ),
    section(
      'Link a car',
      null,
      h('p', { class: 'sub' }, 'In the car, open gigaplay.app, tap PC, and type this code.'),
      codeBlock(code, askCode),
      h('p', { class: 'meta' }, 'It works for an hour. Your car stays linked after that.'),
    ),
    pinSection(),
  );
}

function editPin(what) {
  state.pinEdit = what || null;
  state.pinWait = false;
  state.pinError = null;
  pinDraft = { old: '', pin: '', again: '' };
  render();
  focusPin();
}

function focusPin() {
  const next = [...document.querySelectorAll('.pin-form input')].find((field) => !field.value);
  if (next) next.focus();
  return !!next;
}

function savePin() {
  if (focusPin()) return;
  const what = state.pinEdit;
  const { old, pin, again } = pinDraft;
  const typed = (what === 'set' ? [] : [old]).concat(what === 'remove' ? [] : [pin]);
  if (!typed.every((each) => /^\d{4,8}$/.test(each))) {
    state.pinError = 'A PIN is 4 to 8 digits.';
    return render();
  }
  if (what !== 'remove' && pin !== again) {
    state.pinError = 'The new PINs aren’t the same.';
    pinDraft = { old, pin: '', again: '' };
    shown = '';
    render();
    focusPin();
    return;
  }
  state.pinError = null;
  state.pinWait = true;
  send(what === 'remove' ? { do: 'no_pin', old } : { do: 'pin', pin, old: what === 'change' ? old : null });
  render();
}

function pinField(key, label, hint) {
  const field = h('input', {
    class: 'pin-field',
    type: 'password',
    inputmode: 'numeric',
    autocomplete: 'new-password',
    maxlength: '8',
    placeholder: hint || label,
    'aria-label': label,
    'data-k': 'pin-' + key,
    disabled: state.pinWait,
    oninput: (e) => {
      e.target.value = e.target.value.replace(/\D/g, '').slice(0, 8);
      pinDraft[key] = e.target.value;
    },
    onkeydown: (e) => e.key === 'Enter' && savePin(),
  });
  field.value = pinDraft[key];
  return field;
}

function pinForm() {
  const what = state.pinEdit;
  return h(
    'div',
    { class: 'pin-form' },
    what !== 'set' && pinField('old', 'Current PIN'),
    what !== 'remove' && pinField('pin', 'New PIN', what === 'set' && '4 to 8 digits'),
    what !== 'remove' && pinField('again', 'New PIN again'),
    button(what === 'remove' ? 'Remove PIN' : 'Save', what === 'remove' ? 'danger' : 'white', savePin, { small: true, waiting: state.pinWait, k: 'pin-save' }),
    button('Cancel', 'ghost', () => editPin(), { small: true }),
  );
}

function forgotPin() {
  if (state.playing) {
    state.pinError = 'Stop what’s playing first.';
    return render();
  }
  editPin();
  send({ do: 'forgot_pin' });
}

function pinSection() {
  const len = state.pin;
  const what = state.pinEdit;
  const keys = len
    ? [button('Change PIN', 'graphite', () => editPin('change'), { small: true }), button('Remove', 'ghost', () => editPin('remove'), { small: true })]
    : [button('Set a PIN', 'graphite', () => editPin('set'), { small: true, disabled: len == null })];
  return section(
    'PIN',
    null,
    h('p', { class: 'sub' }, len ? `Your car asks for this ${len}-digit PIN before it plays, again every 12 hours.` : 'Ask for a PIN in your car before it can play anything on this PC.'),
    what ? pinForm() : h('div', { class: 'pin-keys' }, ...keys),
    state.pinError && h('p', { class: 'note error', role: 'status' }, state.pinError),
    state.playing && (what === 'set' || what === 'change') && h('p', { class: 'meta' }, 'Saving it stops what’s playing. Your car goes on once it has the PIN.'),
    (what === 'change' || what === 'remove') &&
      h('div', { class: 'pin-keys' }, h('p', { class: 'meta' }, 'Forgot it? An administrator of this PC can take it off.'), button('Forgot PIN', 'ghost', forgotPin, { small: true })),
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
    { class: 'dialog', role: 'alertdialog', 'aria-modal': 'true', 'aria-labelledby': 'unlink-title', 'aria-describedby': 'unlink-text' },
    h('h2', { id: 'unlink-title' }, 'Unlink every car?'),
    h('p', { id: 'unlink-text' }, 'Each car linked to this PC needs a new code from it to connect again.'),
    h('div', { class: 'actions' }, cancel, sure),
  );
  layer.replaceChildren(h('div', { class: 'scrim', onclick: (e) => e.target === e.currentTarget && close() }, dialog));
  cancel.focus();
}

function gameTile(game) {
  const well = h('div', { class: 'well' }, game.art ? art(game.art, 'games') : icon(game.kind === 'desktop' ? 'pc' : 'games'));
  return h('div', { class: 'game' }, well, h('b', { title: game.name }, game.name));
}

function games() {
  const g = state.games;
  const count = g && g.games && g.games.length;
  const top = head('Games', count ? `${count} in this PC’s library, as your car shows them.` : 'This PC’s library, as your car shows it.');
  if (!g || g === 'waiting') {
    const still = Array.from({ length: 10 }, () => h('div', { class: 'game', 'aria-hidden': 'true' }, h('div', { class: 'well still' }), h('span', { class: 'still line' })));
    return page(top, h('div', { class: 'games', 'aria-busy': 'true' }, still));
  }
  if (g.error) return page(top, empty('alert', 'Couldn’t read the games', g.error, button('Try again', 'graphite', askGames, { icon: 'refresh' })));
  if (!g.games.length) return page(top, empty('games', 'No games yet', 'They show here once your car has opened PC and found this PC’s library.'));
  return page(top, h('div', { class: 'games' }, g.games.map(gameTile)));
}

const empty = (glyph, title, text, key) => h('div', { class: 'empty' }, icon(glyph), h('h2', {}, title), h('p', {}, text), key);

function updateLine() {
  const { update: found, auto_update: automatic } = state.status || {};
  if (!found) return 'Gigaplay for PC updates itself.';
  if (state.installing) return `Installing version ${found}. Gigaplay restarts by itself.`;
  return automatic ? `Version ${found} installs by itself when no game is streaming.` : `Version ${found} is ready to install.`;
}

function installNow() {
  state.installing = true;
  ask('install_update');
  setTimeout(() => {
    state.installing = false;
    render();
  }, 60e3);
  render();
}

function settings() {
  const s = state.status;
  const hello = state.hello || {};
  const logs = state.logs;
  const err = state.settings && state.settings.error;
  return page(
    head('Settings'),
    h(
      'div',
      { class: 'rows' },
      row('Keep this PC awake', 'So your car never finds it asleep.', toggle('Keep this PC awake', s && s.awake, keepAwake)),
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
    section(
      'About',
      null,
      h(
        'div',
        { class: 'rows' },
        row(
          `Gigaplay for PC ${hello.version || ''}`,
          updateLine(),
          s && s.update && !s.auto_update && button('Install now', 'white', installNow, { small: true, disabled: state.installing }),
        ),
        row(
          'Logs',
          logs && logs.error ? logs.error : 'A copy of the latest log, ready to send to support.',
          button('Open logs', 'graphite', () => {
            state.logs = 'waiting';
            send({ do: 'open_logs' });
            render();
          }, { small: true, waiting: logs === 'waiting' }),
        ),
        row('Repair', 'Starts Gigaplay and Sunshine again and relinks this PC. Windows asks first.', button('Repair', 'graphite', () => send({ do: 'repair' }), { small: true })),
        row('Licenses', 'Gigaplay for PC is free software under the GNU GPL.', button('View', 'graphite', () => send({ do: 'licenses' }), { small: true })),
      ),
      h('div', {}, button('gigaplay.app', 'ghost', () => openUrl('https://gigaplay.app/'), { small: true, icon: 'external' })),
    ),
  );
}

const RENDER = { apps, games, cars, settings };

function captionButtons(flow) {
  const win = state.win;
  if (!win) return null;
  const held = (act) => (act === 'maximize' ? (win.hover === 'max' ? ' hover' : '') + (win.pressed ? ' pressed' : '') : '');
  const busy = flow && state.flow && state.flow.stage === 'working';
  const key = (act, glyph, label) =>
    h(
      'button',
      {
        id: 'cap-' + act,
        class: 'cap ' + act + held(act),
        type: 'button',
        title: label,
        tabindex: '-1',
        disabled: act === 'close' && busy,
        'aria-label': label,
        onclick: () => send({ do: 'window', act }),
      },
      svg('0 0 10 10', CAPTION[glyph], 'cap-glyph'),
    );
  return h(
    'div',
    { class: 'caps' },
    key('minimize', 'minimize', 'Minimize'),
    !flow && key('maximize', win.maximized ? 'restore' : 'maximize', win.maximized ? 'Restore' : 'Maximize'),
    key('close', 'close', 'Close'),
  );
}

const brand = () => h('div', { class: 'brand' }, h('img', { src: 'mark.svg', alt: '', width: 20, height: 20, draggable: 'false' }), h('span', {}, 'Gigaplay'));

function deviceMenu() {
  const s = state.status || {};
  const choices = [s.switch, s.main && s.main.do !== 'end' ? s.main : null].filter(Boolean);
  return h(
    'div',
    { class: 'menu', role: 'menu', 'aria-label': (state.hello && state.hello.pc) || 'This PC' },
    (s.rows || []).map((r) => h('div', { class: 'fact' }, h('span', {}, r.name), h('span', { class: 'value' }, r.tone === 'attention' ? icon('alert') : dot(r.tone), r.value))),
    choices.length > 0 && (s.rows || []).length > 0 && h('div', { class: 'sep', role: 'separator' }),
    choices.map((c) =>
      h('button', { class: 'menu-item', type: 'button', role: 'menuitem', 'data-k': 'menu-' + c.do, onclick: () => act(c) }, icon(c.do === 'repair' ? 'wrench' : 'power'), c.label),
    ),
  );
}

let barShown = '';
let capShown = '';

function renderBar(id, flow) {
  const key = JSON.stringify([state.win, flow && state.flow && state.flow.stage]);
  if (key !== barShown) {
    barShown = key;
    document.getElementById(id).replaceChildren(brand(), captionButtons(flow) || '');
  }
  const max = document.getElementById('cap-maximize');
  if (!max) return;
  const r = max.getBoundingClientRect();
  const rect = { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) };
  const said = JSON.stringify(rect);
  if (said !== capShown) {
    capShown = said;
    send({ do: 'window', act: 'caption', max: rect });
  }
}

function renderShell() {
  const s = state.status;
  const narrow = matchMedia('(max-width: 759px)').matches;
  renderBar('bar', false);
  document.getElementById('nav').replaceChildren(
    ...PAGES.map((p) =>
      p
        ? h(
            'button',
            {
              class: 'nav-item',
              type: 'button',
              title: narrow ? p[1] : null,
              'aria-label': p[1],
              'aria-current': state.page === p[0] ? 'page' : null,
              'data-k': 'nav-' + p[0],
              onclick: () => go(p[0]),
            },
            icon(p[2]),
            h('span', { class: 'nav-label' }, p[1]),
          )
        : h('div', { class: 'nav-gap' }),
    ),
  );
  const name = (state.hello && state.hello.pc) || 'This PC';
  const known = s && s.service !== 'waiting' ? s : { state: 'checking', pill: 'Checking' };
  document.getElementById('device').replaceChildren(
    state.menu ? deviceMenu() : '',
    h(
      'button',
      {
        class: 'device',
        type: 'button',
        title: `${name}: ${known.pill}`,
        'aria-haspopup': 'menu',
        'aria-expanded': String(state.menu),
        'data-k': 'device',
        'data-tone': known.state === 'repair' ? 'attention' : TONES[known.state] || 'quiet',
        onclick: () => ((state.menu = !state.menu), render()),
      },
      h('span', { class: 'glyph' }, icon('pc')),
      h('span', { class: 'device-what' }, h('span', { class: 'device-name' }, name), pill(known)),
    ),
  );
  document.getElementById('strip').replaceChildren(strip() || '');
}

let shown = '';

function renderMain(moved) {
  const key = state.page + JSON.stringify(USES[state.page].map((k) => state[k]));
  if (key === shown && !moved) return;
  shown = key;
  const view = RENDER[state.page]();
  view.dataset.page = state.page;
  if (moved) view.classList.add('enter');
  document.getElementById('main').replaceChildren(view);
  document.getElementById('scroll').classList.toggle('first', view.classList.contains('one'));
  ambient();
}

let twoShown = '';

function renderTwo() {
  const two = document.getElementById('two');
  two.hidden = !(state.page === 'apps' && state.hello && firstPage());
  const key = JSON.stringify([state.linked, state.awake, state.code]);
  if (two.hidden || key === twoShown) return;
  twoShown = key;
  two.replaceChildren(...typeCode());
}

function ambient() {
  const layer = document.getElementById('ambient');
  const g = state.games;
  const src = state.page === 'games' && g && g.games && (g.games.find((x) => x.art) || {}).art;
  if (src && layer.dataset.art !== src) {
    layer.dataset.art = src;
    layer.replaceChildren(h('img', { src, alt: '' }));
  }
  layer.classList.toggle('on', !!src);
}

function renderApp(moved) {
  document.getElementById('app').hidden = false;
  const keep = document.activeElement && document.activeElement.dataset.k;
  renderShell();
  renderMain(moved);
  renderTwo();
  if (keep) {
    const again = document.querySelector(`[data-k="${CSS.escape(keep)}"]`);
    if (again && again !== document.activeElement) again.focus();
  }
}

function flowSteps(steps) {
  return h(
    'ol',
    { class: 'rows progress' },
    steps.map((s) =>
      h(
        'li',
        { class: 'row ' + s.mark },
        h('span', { class: 'mark ' + s.mark }, s.mark === 'done' && icon('check'), s.mark === 'active' && h('span', { class: 'spinner' })),
        h('div', { class: 'what' }, h('b', {}, s.name)),
      ),
    ),
  );
}

const badge = (glyph) => h('div', { class: 'badge' }, icon(glyph));
const grow = () => h('div', { class: 'grow' });
const actions = (...keys) => h('div', { class: 'actions' }, ...keys);

function flowParts() {
  const f = state.flow || { stage: state.mode === 'code' || state.mode === 'repair' ? 'working' : 'ready', steps: [] };
  const m = state.mode;
  const logs = (state.hello && state.hello.logs) || 'the logs folder';
  const close = () => send({ do: 'close' });
  if (f.stage === 'failed') {
    return [
      badge('alert'),
      h('h1', {}, 'That didn’t work'),
      h('p', { class: 'problem' }, f.error || ''),
      h('p', { class: 'meta' }, `Details are in ${logs}.`),
      grow(),
      actions(button('Close', 'graphite', close), button('Try again', 'white', () => send({ do: m === 'code' ? 'code' : 'start' }), { icon: 'refresh' })),
    ];
  }
  if (m === 'install' && f.stage === 'ready') {
    return [
      h('h1', {}, 'Gigaplay for PC'),
      h('p', { class: 'sub' }, 'Your apps and games run on this PC. Your car shows them.'),
      h(
        'ul',
        { class: 'rows features' },
        [
          ['games', 'Games', 'Your Steam library, Epic and Xbox app games, or the whole desktop.'],
          ['media', 'Apps', 'Netflix, YouTube TV and more, opened on this PC.'],
          ['car', 'Your car', 'Linked with a code when setup ends.'],
        ].map(([glyph, title, text]) => h('li', { class: 'row' }, h('span', { class: 'glyph' }, icon(glyph)), h('div', { class: 'what' }, h('b', {}, title), h('span', {}, text)))),
      ),
      grow(),
      h('p', { class: 'meta' }, 'Also installs Sunshine, the open-source streaming engine, and a controller driver.'),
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
  if (m === 'code') {
    const done = f.stage === 'done';
    return [
      h('h1', {}, 'Link a car'),
      h('p', { class: 'sub' }, done ? 'In the car, open gigaplay.app, tap PC, and type this code.' : 'Getting a code for your car…'),
      codeBlock(done ? { code: f.code } : null, () => send({ do: 'code' })),
      h('p', { class: 'meta' }, 'It works for an hour. Your car stays linked after that.'),
      grow(),
      actions(button('Done', 'white', close, { disabled: !done })),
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
  renderBar('flow-bar', true);
  document.getElementById('flow-page').replaceChildren(...flowParts());
  if (keep) {
    const again = flow.querySelector(`[data-k="${CSS.escape(keep)}"]`);
    if (again) again.focus();
  }
}

function render(moved) {
  if (state.mode === 'app') renderApp(moved);
  else renderFlow();
}

let copiedTimer = 0;

window.gigaplay = {
  receive(m) {
    switch (m.kind) {
      case 'hello':
        state.hello = m;
        break;
      case 'chrome':
        if (!state.hello || state.hello.chrome === m.chrome) break;
        state.hello.chrome = m.chrome;
        if (m.chrome && state.page === 'apps') askServices();
        break;
      case 'window':
        state.win = { maximized: !!m.maximized, mica: !!m.mica, hover: m.hover || null, pressed: !!m.pressed };
        document.documentElement.classList.toggle('mica', !!m.mica);
        break;
      case 'status':
        if (m.offer_pin && !(state.status && state.status.offer_pin) && state.page === 'cars') askCars();
        if (state.carApp && !m.car_app && state.page === 'apps') askServices();
        if (m.online && state.status && !state.status.online) {
          if (state.linked === null) askCars();
          if (codeShows() && state.code && state.code.error) askCode();
        }
        if (m.service === 'silent') state.waited = true;
        state.status = m;
        state.awake = m.awake;
        state.carApp = !!m.car_app;
        state.playing = m.stream === 'playing';
        if (m.pin != null) state.pin = m.pin;
        if (m.playing && !state.games) askGames();
        break;
      case 'services':
        state.services = Object.fromEntries((m.services || []).map((s) => [s.id, s.state]));
        state.checking = !!m.checking;
        state.unsure = !!m.unsure;
        for (const id of Object.keys(state.signing)) if (state.signing[id] === 'leaving' && state.services[id] !== 'checking') delete state.signing[id];
        if (!m.signing) for (const id of Object.keys(state.opened)) if (state.opened[id] === 'open') mark(id, 'closed');
        // The next window's first check says "Checking…" under these.
        for (const id of Object.keys(state.services)) if (state.services[id] === 'in' && !/^(in|open)$/.test(state.opened[id])) mark(id, 'in');
        break;
      case 'signed_in':
        if (m.error) {
          state.signing[m.app] = { error: m.error };
          say(m.error);
        } else {
          delete state.signing[m.app];
          mark(m.app, 'open');
        }
        break;
      case 'cars':
        heardCars(Array.isArray(m.cars) ? m.cars : m.error ? { error: m.error } : null);
        // An unlink ends the code that let the car in.
        if (state.unlinking && Array.isArray(m.cars) && !m.cars.some((car) => car.id === state.unlinking)) askCode();
        state.unlinking = null;
        break;
      case 'code':
        state.code = { code: m.code, error: m.error, at: Date.now() };
        if (m.error && codeShows()) say(m.error);
        break;
      case 'copied':
        state.copied = m.ok;
        clearTimeout(copiedTimer);
        copiedTimer = setTimeout(() => {
          state.copied = false;
          render();
        }, 2000);
        break;
      case 'pin':
        if (m.ok) {
          state.pin = m.pin;
          editPin();
          break;
        }
        state.pinWait = false;
        state.pinError = m.error;
        pinDraft.old = '';
        render();
        focusPin();
        break;
      case 'unlinked':
        state.unlinked = m;
        if (m.ok) {
          state.unlinking = null;
          askCars();
          askCode();
        }
        break;
      case 'games':
        state.games = m;
        break;
      case 'settings':
        state.settings = m;
        if (state.hello) state.hello.start_with_windows = m.start_with_windows;
        break;
      case 'logs':
        state.logs = m.ok ? null : m;
        break;
      case 'flow':
        state.flow = m;
        break;
      case 'go':
        state.justLinked = false;
        if (m.page) go(m.page);
        break;
    }
    render();
  },
};

document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || !(state.menu || state.arming)) return;
  state.menu = false;
  state.arming = null;
  render();
});

document.addEventListener(
  'click',
  (e) => {
    const menu = state.menu && !e.target.closest('#device');
    const armed = state.arming && !e.target.closest('.danger');
    if (menu) state.menu = false;
    if (armed) state.arming = null;
    if (menu || armed) setTimeout(render);
  },
  true,
);

addEventListener('resize', () => render());
addEventListener('blur', () => document.documentElement.classList.add('away'));
addEventListener('focus', () => {
  document.documentElement.classList.remove('away');
  if (state.mode !== 'app') return;
  if (state.page === 'apps') {
    askServices();
    send({ do: 'cars' });
  }
  if (codeShows()) freshCode();
  tick();
});

function start() {
  if (!USES[state.page]) state.page = 'apps';
  render();
  send({ do: 'ready' });
  if (state.mode !== 'app') return;
  state.opened = kept();
  go(state.page);
  if (chromeOpen()) send({ do: 'services' });
  setInterval(tick, 5000);
  const soon = setInterval(() => (state.linked === null && !state.waited ? send({ do: 'cars' }) : clearInterval(soon)), 1000);
  setTimeout(() => {
    state.waited = true;
    render();
  }, 6000);
}

if (!window.ipc && query.has('demo')) {
  const demo = document.createElement('script');
  demo.src = 'demo.js';
  demo.addEventListener('load', start);
  document.head.append(demo);
} else start();
