// A service's own player, where it has one we know by name (crate::page), in the page's own world:
// Netflix's (its page errors when its video's time is set directly), Peacock's (Sky's player on its
// video), Disney+'s (on its player element) and Hulu's (on its film), as Firefox's Picture-in-Picture
// wrappers and TesFlix reach them; Netflix's caption tracks too. Never searched for: a player that
// isn't where it should be is none (null), and the video itself is used. Times in seconds.
(app, verb, arg) => {
  const netflix = () => {
    const api = globalThis.netflix.appContext.state.playerApp.getAPI().videoPlayer;
    const id = api.getAllPlayerSessionIds().find((s) => String(s).startsWith('watch'));
    const p = id && api.getVideoPlayerBySessionId(id);
    const tracks = () => p.getTimedTextTrackList().filter((x) => !x.isForcedNarrative);
    return (
      p && {
        t: () => p.getCurrentTime() / 1000,
        dur: () => p.getDuration() / 1000,
        play: () => p.play(),
        pause: () => p.pause(),
        seek: (s) => p.seek(Math.round(s * 1000)),
        cc: () => {
          const on = p.getTimedTextTrack();
          const list = tracks().filter((x) => !x.isNoneTrack);
          return list.length ? { on: on && !on.isNoneTrack ? String(on.trackId) : null, list: list.map((x) => ({ id: String(x.trackId), label: String(x.displayName || '') })) } : null;
        },
        show: (id) => {
          const x = tracks().find((t) => (id === null ? t.isNoneTrack : String(t.trackId) === id));
          return x ? (p.setTimedTextTrack(x), true) : null;
        },
      }
    );
  };
  const peacock = () => {
    const v = [...document.querySelectorAll('video')].find((x) => x.cvsdkSession);
    const p = v && v.cvsdkSession;
    return (
      p && {
        t: () => p.getCurrentTime(),
        dur: () => p.getDuration(),
        play: () => p.play(),
        pause: () => p.pause(),
        seek: (s) => p.seek(s, !v.paused),
      }
    );
  };
  const disneyplus = () => {
    const p = (document.querySelector('disney-web-player') || {}).mediaPlayer;
    return (
      p &&
      p.heartbeat && {
        t: () => p.heartbeat.playheadPosition / 1000,
        dur: () => p.heartbeat.playbackDuration / 1000,
        play: () => p.play(),
        pause: () => p.pause(),
        seek: (s) => p.seek(Math.round(s * 1000)),
      }
    );
  };
  const hulu = () => {
    const v = document.querySelector('#content-video-player');
    const p = v && v.__HuluDashPlayer__;
    return (
      p && {
        t: () => v.currentTime,
        dur: () => p.duration,
        play: () => p.play(),
        pause: () => p.pause(),
        seek: (s) => (p.currentTime = s),
      }
    );
  };
  let p = null;
  try {
    p = { netflix, peacock, disneyplus, hulu }[app]();
  } catch {}
  if (!p) return null;
  try {
    const t = p.t();
    const dur = p.dur();
    if (verb === 'state') {
      if (!Number.isFinite(t) || !(dur > 0)) return null;
      let cc;
      try {
        cc = p.cc && p.cc();
      } catch {}
      return cc === undefined ? { t, dur } : { t, dur, cc };
    }
    if (verb === 'cc') return p.show ? p.show(arg) : null;
    if (verb === 'play') p.play();
    else if (verb === 'pause') p.pause();
    else if (verb === 'seek') p.seek(Math.max(0, Math.min(arg, dur - 1)));
    else return null;
    return true;
  } catch {
    return null;
  }
}
