'use strict';

(() => {
  const q = new URLSearchParams(location.search);
  const scene = q.get('demo');
  const mode = q.get('mode') || 'app';
  const reply = (m) => setTimeout(() => window.gigaplay.receive(m), 30);
  const names = ['Netflix', 'YouTube TV', 'Hulu', 'Disney+', 'HBO Max', 'Prime Video', 'Peacock', 'Paramount+', 'Crunchyroll', 'Apple TV', 'Twitch', 'Spotify'];
  const ids = ['netflix', 'youtubetv', 'hulu', 'disneyplus', 'hbomax', 'primevideo', 'peacock', 'paramountplus', 'crunchyroll', 'appletv', 'twitch', 'spotify'];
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
    online: true,
    stream: 'none',
    playing: null,
    update: null,
  };
  const statuses = {
    streaming: Object.assign({}, ready, {
      state: 'streaming',
      pill: 'Streaming',
      title: 'Playing in your car',
      text: 'This PC’s screen is at the car’s size while it plays. Ending it here closes it and puts the screen back.',
      main: { do: 'end', label: 'End stream' },
      stream: 'playing',
      playing: 'Ember Road (Steam)',
      rows: [rows[0], { name: 'Sunshine', value: 'Running', tone: 'good' }, rows[2]],
    }),
    netflix: Object.assign({}, ready, {
      state: 'streaming',
      pill: 'Streaming',
      title: 'Playing in your car',
      text: 'This PC’s screen is at the car’s size while it plays. Ending it here closes it and puts the screen back.',
      main: { do: 'end', label: 'End stream' },
      stream: 'playing',
      playing: 'Netflix',
    }),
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
    update: Object.assign({}, ready, { auto_update: false, update: '0.2.49' }),
  };
  const titles = ['Ember Road', 'Low Orbit', 'Night Market', 'Tidewater', 'Signal Lost', 'Paper Kingdom', 'Glass Canyon', 'Iron Meadow', 'Last Light Racing', 'Northbound'];
  const games = [{ app: 'Steam Big Picture', name: 'Steam', art: null, kind: 'steam' }].concat(
    titles.map((t, i) => ({ app: t + ' (Steam)', name: t, art: `https://demo.invalid/art/${i}.svg`, kind: 'steam-game' })),
  );
  const steps = {
    install: ['Controller driver', 'Streaming engine', 'Gigaplay for PC', 'Linking this PC'],
    uninstall: ['Stopping Gigaplay', 'Cleaning up Sunshine', 'Removing files'],
    repair: ['Sunshine', 'Linking this PC', 'Gigaplay’s service', 'Controller driver'],
    code: [],
  };
  const marks = (list, at) => list.map((name, i) => ({ name, mark: i < at ? 'done' : i === at ? 'active' : 'pending' }));
  const flows = {
    ready: { stage: 'ready', steps: [] },
    working: { stage: 'working', steps: marks(steps[mode] || [], 1) },
    done: { stage: 'done', steps: marks(steps[mode] || [], 9), code: '482913' },
    failed: {
      stage: 'failed',
      steps: [],
      error: 'Windows is still installing something else (Windows Update, or another program’s setup) and only does one installation at a time, so Sunshine couldn’t install. Let that finish, then run Gigaplay Setup again.',
    },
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
            pc: 'GAMING-PC',
            apps: ids.map((id, i) => ({ id, name: names[i] })),
            chrome: scene !== 'nochrome',
            start_with_windows: true,
            logs: 'C:\\Program Files\\Gigaplay\\logs',
          });
          if (mode === 'app') reply(statuses[scene] || ready);
          else reply(Object.assign({ kind: 'flow' }, flows[scene] || flows.ready));
          break;
        case 'code':
          reply({ kind: 'code', code: '482913' });
          break;
        case 'games':
          reply(scene === 'nogames' ? { kind: 'games', games: [] } : { kind: 'games', games });
          break;
        case 'copy':
          reply({ kind: 'copied', ok: true });
          break;
        case 'unlink_all':
          reply({ kind: 'unlinked', ok: true, text: '2 cars unlinked. Each needs a new code to connect again.' });
          break;
        case 'sign_in':
          reply({ kind: 'signed_in', app: m.app, error: null });
          break;
        case 'check_updates':
          reply({ kind: 'checked', online: true, update: null, auto_update: true });
          break;
      }
    },
  };
})();
