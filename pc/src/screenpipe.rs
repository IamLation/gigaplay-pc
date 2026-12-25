use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{
        mpsc::{self, UnboundedReceiver, UnboundedSender},
        watch,
    },
    time::Instant,
};
use tracing::{info, warn};

use crate::{
    local::{self, Stream},
    session,
    showing::{Id, Pick, Screen},
    state, sunshine,
};

pub const PIPE: &str = r"\\.\pipe\GigaplayScreens";
pub const PICTURE: u8 = 11;
pub const FRAME: usize = 512 * 1024;
const REMEMBERED: &str = "screen.json";
const PUT_BACK_WITHIN: Duration = Duration::from_secs(10);
const LET_GO_AFTER: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Ask {
    pub n: u32,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Show { id: Id, w: u32, h: u32 },
    Own(bool),
    Look(bool),
    Pics(Vec<Id>),
    Follow(bool),
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(untagged)]
pub enum Said {
    Screens { screens: Vec<Screen> },
    Done { done: u32, ok: bool },
    Game { game: Id },
}

#[derive(Debug, PartialEq)]
pub enum Heard {
    Screens(Vec<Screen>),
    Done(u32),
    Picture(Vec<u8>),
    Game(Id),
}

struct Helper {
    id: u32,
    asks: UnboundedSender<Ask>,
    screens: Option<Vec<Screen>>,
}

static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
static STREAM: Mutex<Option<UnboundedSender<Heard>>> = Mutex::new(None);
static PICK: Mutex<Pick> = Mutex::new(Pick::None);
static NUMBERS: AtomicU32 = AtomicU32::new(1);

pub async fn read(pipe: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let length = pipe.read_u32().await? as usize;
    if length > FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; length];
    pipe.read_exact(&mut frame).await?;
    Ok(frame)
}

pub async fn write(pipe: &mut (impl AsyncWrite + Unpin), frame: &[u8]) -> io::Result<()> {
    pipe.write_u32(frame.len() as u32).await?;
    pipe.write_all(frame).await
}

pub fn listen() -> UnboundedReceiver<Heard> {
    let (stream, heard) = mpsc::unbounded_channel();
    if let Ok(helper) = HELPER.lock() {
        if let Some(screens) = helper.as_ref().and_then(|helper| helper.screens.clone()) {
            let _ = stream.send(Heard::Screens(screens));
        }
        if let Ok(mut current) = STREAM.lock() {
            *current = Some(stream);
        }
    }
    heard
}

pub fn ask(what: What) -> Option<u32> {
    let helper = HELPER.lock().ok()?;
    let n = NUMBERS.fetch_add(1, Ordering::SeqCst);
    helper.as_ref()?.asks.send(Ask { n, what }).ok().map(|()| n)
}

pub fn picked() -> Pick {
    PICK.lock().map(|pick| *pick).unwrap_or_default()
}

pub fn pick(picked: Pick) {
    if let Ok(mut pick) = PICK.lock() {
        *pick = picked;
    }
}

pub fn remembered() -> Option<Id> {
    serde_json::from_slice(&std::fs::read(state::data_dir().join(REMEMBERED)).ok()?).ok()
}

pub fn remember(id: Id) {
    if let Err(err) = state::write_json(REMEMBERED, &id) {
        warn!("remember the desktop's screen: {err:#}");
    }
}

pub async fn serve(mut stop: watch::Receiver<bool>) {
    let create = |first| local::create_for(local::ours_only(), PIPE, first);
    let mut waiting = loop {
        match create(true) {
            Ok(pipe) => break pipe,
            Err(err) => {
                warn!("the PC's screens can't be told apart: {err:#}");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                    _ = stop.changed() => return,
                }
            }
        }
    };
    loop {
        tokio::select! {
            connected = waiting.connect() => {
                let next = match create(false) {
                    Ok(next) => next,
                    Err(err) => {
                        warn!("{err:#}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let pipe = std::mem::replace(&mut waiting, next);
                // Another Moonlight's app starts one too: its screens aren't ours to size.
                if connected.is_ok() && crate::pagepipe::at_the_screen(&pipe) && session::phase().0 != Stream::None {
                    tokio::spawn(helper(pipe));
                }
            }
            _ = stop.changed() => return,
        }
    }
}

async fn helper(pipe: impl AsyncRead + AsyncWrite) {
    let id = NUMBERS.fetch_add(1, Ordering::SeqCst);
    let (asks, mut asked) = mpsc::unbounded_channel();
    if let Ok(mut helper) = HELPER.lock() {
        *helper = Some(Helper { id, asks, screens: None });
    }
    let (mut from, mut to) = tokio::io::split(pipe);
    let reading = async {
        while let Ok(frame) = read(&mut from).await {
            hear(id, frame);
        }
    };
    let writing = async {
        while let Some(ask) = asked.recv().await {
            let Ok(frame) = serde_json::to_vec(&ask) else { continue };
            if write(&mut to, &frame).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = reading => {}
        () = writing => {}
        () = needed() => {}
    }
    if let Ok(mut helper) = HELPER.lock() {
        helper.take_if(|helper| helper.id == id);
    }
}

fn hear(id: u32, frame: Vec<u8>) {
    let heard = match serde_json::from_slice(&frame) {
        _ if frame.first() == Some(&PICTURE) => Heard::Picture(frame),
        Ok(Said::Screens { screens }) => {
            if let Ok(mut helper) = HELPER.lock()
                && let Some(helper) = helper.as_mut().filter(|helper| helper.id == id)
            {
                helper.screens = Some(screens.clone());
            }
            Heard::Screens(screens)
        }
        Ok(Said::Done { done, ok }) => {
            if !ok {
                info!("the screens keep the sizes they have");
            }
            Heard::Done(done)
        }
        Ok(Said::Game { game }) => Heard::Game(game),
        Err(err) => return warn!("unreadable from the screens' helper: {err}"),
    };
    if let Ok(stream) = STREAM.lock()
        && let Some(stream) = stream.as_ref()
    {
        let _ = stream.send(heard);
    }
}

#[derive(PartialEq, Debug)]
enum Hold {
    On,
    PutBack,
    LetGo,
}

fn hold(over_for: Duration, noted: bool) -> Hold {
    if !noted || over_for >= LET_GO_AFTER {
        Hold::LetGo
    } else if over_for >= PUT_BACK_WITHIN {
        Hold::PutBack
    } else {
        Hold::On
    }
}

async fn needed() {
    let mut over: Option<Instant> = None;
    let mut asked = false;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if session::phase().0 != Stream::None {
            (over, asked) = (None, false);
            continue;
        }
        match hold(over.get_or_insert_with(Instant::now).elapsed(), sunshine::note().is_some()) {
            Hold::On => {}
            Hold::PutBack if !asked => {
                info!("Sunshine couldn't put the screens back: our helper does");
                asked = ask(What::Own(true)).is_some();
            }
            Hold::PutBack => {}
            Hold::LetGo => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Id = Id(0x9f3a21c4);

    #[test]
    fn questions_and_answers_to_the_letter() {
        let ask = |n, what| serde_json::to_string(&Ask { n, what }).unwrap();
        assert_eq!(ask(7, What::Show { id: MAIN, w: 1024, h: 768 }), r#"{"n":7,"show":{"id":"9f3a21c4","w":1024,"h":768}}"#);
        assert_eq!(ask(8, What::Own(true)), r#"{"n":8,"own":true}"#);
        assert_eq!(ask(9, What::Look(true)), r#"{"n":9,"look":true}"#);
        assert_eq!(ask(10, What::Pics(vec![Id(0x07be11d2)])), r#"{"n":10,"pics":["07be11d2"]}"#);
        assert_eq!(ask(11, What::Follow(true)), r#"{"n":11,"follow":true}"#);
        let read: Ask = serde_json::from_str(r#"{"n":7,"show":{"id":"9f3a21c4","w":1024,"h":768}}"#).unwrap();
        assert_eq!(read, Ask { n: 7, what: What::Show { id: MAIN, w: 1024, h: 768 } });
        let screens = vec![Screen { id: MAIN, x: 0, y: -8, w: 1024, h: 768, card: true }];
        for (said, text) in [
            (Said::Screens { screens }, r#"{"screens":[{"id":"9f3a21c4","x":0,"y":-8,"w":1024,"h":768,"card":true}]}"#),
            (Said::Screens { screens: Vec::new() }, r#"{"screens":[]}"#),
            (Said::Done { done: 7, ok: false }, r#"{"done":7,"ok":false}"#),
            (Said::Game { game: MAIN }, r#"{"game":"9f3a21c4"}"#),
        ] {
            assert_eq!(serde_json::to_string(&said).unwrap(), text);
            assert_eq!(serde_json::from_str::<Said>(text).unwrap(), said);
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn a_frame_is_its_length_and_its_bytes_and_never_too_long() {
        runtime().block_on(async {
            let (mut here, mut there) = tokio::io::duplex(FRAME + 64);
            write(&mut here, b"{}").await.unwrap();
            let mut bytes = [0; 6];
            there.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"\0\0\0\x02{}");
            write(&mut here, &vec![7; FRAME]).await.unwrap();
            assert_eq!(read(&mut there).await.unwrap().len(), FRAME);
            here.write_u32(FRAME as u32 + 1).await.unwrap();
            assert!(read(&mut there).await.is_err());
            here.write_u32(5).await.unwrap();
            drop(here);
            assert!(read(&mut there).await.is_err(), "cut short");
        });
    }

    #[test]
    fn the_newest_helper_counts_and_a_stream_hears_what_is_known() {
        let _alone = state::alone();
        runtime().block_on(async {
            assert_eq!(ask(What::Look(true)), None, "no helper");
            let (mut first, pipe) = tokio::io::duplex(4096);
            let one = tokio::spawn(helper(pipe));
            write(&mut first, br#"{"screens":[{"id":"9f3a21c4","x":0,"y":0,"w":1024,"h":768,"card":true}]}"#).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            let mut heard = listen();
            assert!(matches!(heard.recv().await, Some(Heard::Screens(screens)) if screens.len() == 1), "the list from before the stream");
            let n = ask(What::Own(true)).unwrap();
            assert_eq!(read(&mut first).await.unwrap(), format!(r#"{{"n":{n},"own":true}}"#).as_bytes());
            write(&mut first, format!(r#"{{"done":{n},"ok":true}}"#).as_bytes()).await.unwrap();
            assert_eq!(heard.recv().await, Some(Heard::Done(n)));
            write(&mut first, b"\x0b\x07\xbe\x11\xd2\x89PNG").await.unwrap();
            assert_eq!(heard.recv().await, Some(Heard::Picture(b"\x0b\x07\xbe\x11\xd2\x89PNG".to_vec())), "as the car gets it");

            let (mut second, pipe) = tokio::io::duplex(4096);
            let two = tokio::spawn(helper(pipe));
            assert!(read(&mut first).await.is_err(), "the older one is let go");
            one.await.unwrap();
            let n = ask(What::Look(true)).unwrap();
            assert_eq!(read(&mut second).await.unwrap(), format!(r#"{{"n":{n},"look":true}}"#).as_bytes());
            let mut again = listen();
            assert!(again.try_recv().is_err(), "the older one's list went with it");
            drop(second);
            two.await.unwrap();
            assert_eq!(ask(What::Look(true)), None, "a helper that is killed is only gone");
        });
        *STREAM.lock().unwrap() = None;
    }

    #[test]
    fn the_helper_stays_until_the_screens_are_back() {
        let secs = Duration::from_secs;
        assert_eq!(hold(secs(0), false), Hold::LetGo, "Sunshine put them back");
        assert_eq!(hold(secs(9), true), Hold::On);
        assert_eq!(hold(secs(10), true), Hold::PutBack);
        assert_eq!(hold(secs(15), true), Hold::LetGo);
    }

    #[test]
    fn only_administrators_and_the_service_open_the_pipe() {
        let name = format!(r"\\.\pipe\GigaplayScreensTest{}", std::process::id());
        runtime().block_on(async {
            let pipe = local::create_for(local::ours_only(), &name, true).unwrap();
            let found = crate::acl::read(&pipe).unwrap();
            assert!(["SY", "BA", "LS"].iter().all(|who| found.contains(&format!("(A;;FA;;;{who})"))) && found.matches("(A;").count() == 3, "{found}");
            assert!(local::create_for(local::ours_only(), &name, true).is_err(), "nobody makes it twice");
        });
    }

    #[test]
    fn the_desktops_screen_is_remembered_and_a_pick_lasts_until_it_is_forgotten() {
        let _alone = state::alone();
        assert_eq!(remembered(), None);
        remember(MAIN);
        assert_eq!(remembered(), Some(MAIN));
        std::fs::write(state::data_dir().join(REMEMBERED), "[]").unwrap();
        assert_eq!(remembered(), None);
        pick(Pick::Tapped(MAIN));
        assert_eq!(picked(), Pick::Tapped(MAIN));
        pick(Pick::None);
        let _ = std::fs::remove_dir_all(state::data_dir());
    }
}
