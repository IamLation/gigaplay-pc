'use strict';

(() => {
  const q = new URLSearchParams(location.search);
  const scene = q.get('demo');
  const mode = q.get('mode') || 'app';
  const reply = (m, ms = 30) => setTimeout(() => window.gigaplay.receive(m), ms);
  const names = ['Netflix', 'YouTube TV', 'Hulu', 'Disney+', 'HBO Max', 'Prime Video', 'Peacock', 'Paramount+', 'Crunchyroll', 'Apple TV', 'Twitch', 'Spotify', 'Tubi', 'Pluto TV', 'ESPN', 'Sling TV', 'Fubo', 'Instagram', 'TikTok', 'X', 'Reddit', 'Facebook'];
  const ids = ['netflix', 'youtubetv', 'hulu', 'disneyplus', 'hbomax', 'primevideo', 'peacock', 'paramountplus', 'crunchyroll', 'appletv', 'twitch', 'spotify', 'tubi', 'plutotv', 'espn', 'sling', 'fubo', 'instagram', 'tiktok', 'x', 'reddit', 'facebook'];
  const hidden = { netflix: 'hidden', disneyplus: 'hidden', hbomax: 'hidden', paramountplus: 'hidden', primevideo: 'hidden', tubi: 'hidden', plutotv: 'hidden', espn: 'hidden', sling: 'hidden', fubo: 'hidden' };
  const none = /^(nocars|nochrome|nocode|nocars-off)$/.test(scene);
  const signedIn = Object.assign({}, hidden, none ? {} : { youtubetv: 'in', spotify: 'in', instagram: 'in' });
  const mixed = Object.assign({}, hidden, { youtubetv: 'out', hulu: 'out', primevideo: 'in', peacock: 'in' });
  const services = Object.fromEntries(
    ids.map((id) => [id, scene === 'checking' ? hidden[id] || 'checking' : scene === 'mixed' ? mixed[id] || 'out' : signedIn[id] || 'out']),
  );
  const ago = (days) => {
    const d = new Date(Date.now() - days * 864e5);
    return [d.getFullYear(), String(d.getMonth() + 1).padStart(2, '0'), String(d.getDate()).padStart(2, '0')].join('-');
  };
  let cars = [
    { id: 'a1', label: 'Tesla', linked: ago(3), used: ago(0) },
    { id: 'a2', label: 'Chrome on Windows', linked: ago(12), used: ago(5) },
    { id: 'a3', label: null, linked: null, used: ago(1) },
    { id: 'older', label: null, linked: null, used: ago(26) },
  ];
  if (none) cars = [];
  let chrome = !/nochrome/.test(scene);
  let signing = false;
  const mark = (marks) => localStorage.setItem('opened', JSON.stringify(marks));
  if (!q.has('keep')) mark(scene === 'mixed' ? { netflix: 'closed', hulu: 'closed', disneyplus: 'closed' } : scene === 'checking' ? { youtubetv: 'in', spotify: 'in' } : {});
  const win = { kind: 'window', maximized: scene === 'maximized', mica: q.get('mica') === '1', hover: scene === 'maxhover' ? 'max' : null, pressed: false };
  const rows = [
    { name: 'Gigaplay’s server', value: 'Connected', tone: 'good' },
    { name: 'Sunshine', value: 'Starts when you play', tone: 'quiet' },
    { name: 'Controller driver', value: 'Running', tone: 'good' },
  ];
  const ready = {
    kind: 'status',
    service: 'answer',
    state: 'ready',
    pill: 'Ready',
    title: 'Ready for your car',
    text: 'In the car, open gigaplay.app and tap PC.',
    main: null,
    switch: { do: 'off', label: 'Turn off' },
    rows,
    awake: true,
    auto_update: true,
    pin: 0,
    offer_pin: false,
    online: true,
    stream: 'none',
    playing: null,
    car_app: false,
    update: null,
  };
  const playing = {
    state: 'streaming',
    pill: 'Streaming',
    title: 'Playing in your car',
    text: 'The screen your car shows is at the car’s size while it plays. Ending it here closes it and puts the screen back.',
    main: { do: 'end', label: 'End stream' },
    stream: 'playing',
    rows: [rows[0], { name: 'Sunshine', value: 'Running', tone: 'good' }, rows[2]],
  };
  const statuses = {
    streaming: Object.assign({}, ready, playing, { playing: 'Ember Road (Steam)' }),
    netflix: Object.assign({}, ready, playing, { playing: 'Netflix', car_app: true }),
    off: Object.assign({}, ready, { state: 'off', pill: 'Off', title: 'Gigaplay is off', text: 'Your car can’t start games on this PC until you turn it on.', main: { do: 'on', label: 'Turn on' }, switch: null }),
    broken: Object.assign({}, ready, {
      service: 'silent',
      state: 'repair',
      pill: 'Needs repair',
      title: 'Gigaplay isn’t running',
      text: 'Its background service has stopped, so your car can’t reach this PC. Repair starts it again.',
      main: { do: 'repair', label: 'Repair' },
      switch: null,
      rows: [],
      awake: null,
      auto_update: null,
    }),
    connecting: Object.assign({}, ready, {
      state: 'connecting',
      pill: 'Connecting',
      online: false,
      rows: [{ name: 'Gigaplay’s server', value: 'Connecting', tone: 'busy' }, rows[1], rows[2]],
    }),
    update: Object.assign({}, ready, { auto_update: false, update: '0.2.49' }),
    offer: Object.assign({}, ready, { pin: 0, offer_pin: true }),
    offerplaying: Object.assign({}, ready, playing, { playing: 'Netflix', car_app: true, pin: 0, offer_pin: true }),
    'nocars-off': Object.assign({}, ready, { state: 'off', pill: 'Off', title: 'Gigaplay is off', text: 'Your car can’t start games on this PC until you turn it on.', main: { do: 'on', label: 'Turn on' }, switch: null }),
    pin: Object.assign({}, ready, { pin: 4 }),
    pinplaying: Object.assign({}, ready, playing, { playing: 'Netflix', car_app: true, pin: 4 }),
  };
  const titles = ['Ember Road', 'Low Orbit', 'Night Market', 'Tidewater', 'Signal Lost', 'Paper Kingdom', 'Glass Canyon', 'Iron Meadow', 'Last Light Racing', 'Northbound'];
  const games = [{ app: 'Steam Big Picture', name: 'Steam', art: null, kind: 'steam' }].concat(
    titles.map((t, i) => ({ app: t + ' (Steam)', name: t, art: `https://demo.invalid/art/${i}.svg`, kind: 'steam-game' })),
  );
  const steps = {
    install: ['Controller driver', 'Streaming engine', 'Gigaplay for PC', 'Getting this PC ready'],
    uninstall: ['Stopping Gigaplay', 'Cleaning up Sunshine', 'Removing files'],
    repair: ['Sunshine', 'Linking this PC', 'Gigaplay’s service', 'Controller driver'],
    code: [],
  };
  const marks = (list, at) => list.map((name, i) => ({ name, mark: i < at ? 'done' : i === at ? 'active' : 'pending' }));
  const flows = {
    ready: { stage: 'ready', steps: [] },
    working: { stage: 'working', steps: marks(steps[mode] || [], 1) },
    done: { stage: mode === 'install' ? 'working' : 'done', steps: marks(steps[mode] || [], 9), code: '7HQ4-M2XD' },
    failed: {
      stage: 'failed',
      steps: [],
      error: 'Windows is still installing something else (Windows Update, or another program’s setup) and only does one installation at a time, so Sunshine couldn’t install. Let that finish, then run Gigaplay Setup again.',
    },
  };
  const sendServices = () => reply({ kind: 'services', signing, checking: scene === 'checking', unsure: false, services: ids.map((id) => ({ id, state: services[id] })) }, 120);
  const sendCars = () => {
    if (scene === 'oldserver') reply({ kind: 'cars', cars: null }, 120);
    else if (scene === 'carsoffline') reply({ kind: 'cars', cars: null, error: 'This PC can’t reach Gigaplay right now. Check its internet and try again.' }, 120);
    else if (scene !== 'carswaiting') reply({ kind: 'cars', cars }, 120);
  };

  window.demo = {
    links: () => (cars = [{ id: 'a1', label: 'Tesla', linked: ago(0), used: ago(0) }]),
    unlinks: () => (cars = []),
    getsChrome: () => (chrome = true),
    closes: (app, state) => {
      signing = false;
      if (state) services[app] = state;
      sendServices();
    },
    says: (m) => reply(Object.assign({}, ready, m)),
  };
  window.ipc = {
    postMessage(text) {
      const m = JSON.parse(text);
      switch (m.do) {
        case 'ready':
          reply({
            kind: 'hello',
            mode,
            version: '0.2.48',
            pc: 'DESKTOP-7Q2L',
            apps: ids.map((id, i) => ({ id, name: names[i], more: i >= 12 })),
            chrome,
            start_with_windows: true,
            logs: 'C:\\Program Files\\Gigaplay\\logs',
          });
          reply(win);
          if (mode === 'app') reply(statuses[scene] || ready);
          else reply(Object.assign({ kind: 'flow' }, flows[scene] || flows.ready));
          break;
        case 'window':
          if (m.act === 'maximize') {
            win.maximized = !win.maximized;
            reply(win);
          }
          break;
        case 'services':
          sendServices();
          break;
        case 'sign_in':
          signing = true;
          reply({ kind: 'signed_in', app: m.app, error: null }, 300);
          break;
        case 'chrome':
          reply({ kind: 'chrome', chrome });
          break;
        case 'sign_out':
          services[m.app] = 'checking';
          sendServices();
          setTimeout(() => {
            services[m.app] = hidden[m.app] || 'out';
            sendServices();
          }, 1500);
          break;
        case 'cars':
          sendCars();
          break;
        case 'unlink':
          cars = cars.filter((car) => car.id !== m.id);
          setTimeout(sendCars, 400);
          break;
        case 'unlink_all':
          cars = [];
          reply({ kind: 'unlinked', ok: true, text: '4 cars unlinked. Each needs a new code to connect again.' }, 300);
          break;
        case 'pin':
        case 'no_pin':
          if (m.old && m.old !== '2468') reply({ kind: 'pin', error: 'That PIN isn’t right. 4 tries left.' }, 300);
          else reply({ kind: 'pin', ok: true, pin: m.pin ? m.pin.length : 0 }, 300);
          break;
        case 'forgot_pin':
          reply(Object.assign({}, ready, { pin: 0 }), 1500);
          break;
        case 'code':
          if (scene === 'nocode') reply({ kind: 'code', error: 'Couldn’t get a code. Check this PC’s internet, then try again.' });
          else reply({ kind: 'code', code: '7HQ4-M2XD' });
          break;
        case 'games':
          reply(scene === 'nogames' ? { kind: 'games', games: [] } : { kind: 'games', games });
          break;
        case 'copy':
          reply({ kind: 'copied', ok: true });
          break;
      }
    },
  };
})();
