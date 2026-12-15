// A service's own player, where it has one we know by name (crate::page), in the page's own world:
// Netflix's (its page errors when its video's time is set directly) and Peacock's (Sky's player
// on its video), as Firefox's Picture-in-Picture wrappers and TesFlix reach them. Never searched
// for: a player that isn't where it should be is none (null), and the video itself is used.
// Times in seconds.
(app, verb, arg) => {
  const netflix = () => {
    const api = globalThis.netflix.appContext.state.playerApp.getAPI().videoPlayer;
    const id = api.getAllPlayerSessionIds().find((s) => String(s).startsWith('watch'));
    const p = id && api.getVideoPlayerBySessionId(id);
    return (
      p && {
        t: () => p.getCurrentTime() / 1000,
        dur: () => p.getDuration() / 1000,
        play: () => p.play(),
        pause: () => p.pause(),
        seek: (s) => p.seek(Math.round(s * 1000)),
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
  let p = null;
  try {
    p = { netflix, peacock }[app]();
  } catch {}
  if (!p) return null;
  try {
    const t = p.t();
    const dur = p.dur();
    if (verb === 'state') return Number.isFinite(t) && dur > 0 ? { t, dur } : null;
    if (verb === 'play') p.play();
    else if (verb === 'pause') p.pause();
    else if (verb === 'seek') p.seek(Math.max(0, Math.min(arg, dur - 1)));
    else if (verb === 'skip') p.seek(Math.max(0, Math.min(t + arg, dur - 1)));
    else return null;
    return true;
  } catch {
    return null;
  }
}
