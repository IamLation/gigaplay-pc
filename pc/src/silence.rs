use anyhow::Result;
use serde_json::{Value, json};
use tracing::warn;

use crate::sound::Playing;

const STEADY_PACKETS: u64 = 100;
const STEADY_SECONDS: u32 = 3;
const HEARD_SECONDS: u32 = 8;

#[derive(Default)]
pub struct Silence {
    audio: u64,
    steady: u32,
    heard: u32,
    told: bool,
    asking: bool,
    deaf: bool,
}

impl Silence {
    /// Once a second: whether to look at the PC's outputs now.
    pub fn second(&mut self, audio: u64) -> bool {
        let came = audio - self.audio;
        self.audio = audio;
        self.steady = if came >= STEADY_PACKETS { self.steady + 1 } else { 0 };
        if came > 0 {
            self.heard = self.heard.saturating_sub(1);
        }
        let ask = came == 0 && !self.told && !self.asking && !self.deaf;
        self.asking |= ask;
        ask
    }

    pub fn back(&mut self) -> Option<Value> {
        if self.steady < STEADY_SECONDS {
            return None;
        }
        self.heard = 0;
        std::mem::take(&mut self.told).then(|| json!({ "t": "sound", "on": true }))
    }

    pub fn hear(&mut self, looked: Result<Option<Playing>>) -> Option<Value> {
        self.asking = false;
        let playing = looked.unwrap_or_else(|err| {
            warn!("the outputs' levels can't be read: {err:#}");
            self.deaf = true;
            None
        });
        let Some(playing) = playing else {
            self.heard = self.heard.saturating_sub(1);
            return None;
        };
        self.heard += 1;
        if self.heard < HEARD_SECONDS {
            return None;
        }
        self.told = true;
        Some(json!({ "t": "sound", "on": false, "to": playing.name, "broken": playing.broken }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headphones() -> Result<Option<Playing>> {
        Ok(Some(Playing { name: "Headphones".into(), broken: false }))
    }

    fn pass(silence: &mut Silence, audio: u64, looked: Result<Option<Playing>>) -> Option<Value> {
        if silence.second(audio) { silence.hear(looked) } else { silence.back() }
    }

    fn told() -> Silence {
        let mut silence = Silence::default();
        let words: Vec<_> = (0..20).filter_map(|_| pass(&mut silence, 0, headphones())).collect();
        assert_eq!(words, [json!({ "t": "sound", "on": false, "to": "Headphones", "broken": false })]);
        silence
    }

    #[test]
    fn told_once_after_eight_seconds_and_then_not_asked() {
        assert!(!told().second(0));
    }

    #[test]
    fn a_quiet_pc_is_no_fault() {
        let mut silence = Silence::default();
        assert!((0..60).all(|_| pass(&mut silence, 0, Ok(None)).is_none()));
    }

    #[test]
    fn a_short_sound_elsewhere_is_let_be() {
        let mut silence = Silence::default();
        assert!((0..60).all(|i| pass(&mut silence, 0, if i % 3 == 0 { headphones() } else { Ok(None) }).is_none()));
    }

    #[test]
    fn sound_in_bursts_reaches_the_car() {
        let mut silence = Silence::default();
        assert!((1..120).all(|i| pass(&mut silence, i / 2 * 60, headphones()).is_none()));
    }

    #[test]
    fn one_question_at_a_time_and_none_after_a_failure() {
        let mut silence = Silence::default();
        assert!(silence.second(0) && !silence.second(0));
        assert!(silence.hear(Err(anyhow::anyhow!("no rights"))).is_none());
        assert!(!silence.second(0));
    }

    #[test]
    fn sound_that_comes_back_is_told_but_not_a_ding() {
        let mut silence = told();
        assert!(pass(&mut silence, 136, headphones()).is_none());
        assert!(pass(&mut silence, 136, headphones()).is_none());
        let words: Vec<_> = (1..=5).map(|i| pass(&mut silence, 136 + 200 * i, headphones()).is_some()).collect();
        assert_eq!(words, [false, false, true, false, false]);
    }
}
