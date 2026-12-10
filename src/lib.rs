//! Vicefy (`viper_vicefy`): a phone music player for GTA VI, plus a chase soundtrack.
//!
//! - **Phone Player**: GTA VI radio stations (browse, favorite, focus the radio wheel on one) and
//!   your own MP3/WAV files from `mods\viper-vicefy\music\`, with a Now Playing banner, auto-pause
//!   in cutscenes and water, and an optional "require headphones on foot" mode.
//!   Keys: Play / Pause `Numpad7`, Next Track `Numpad8` (rebindable).
//! - **Chase Soundtrack** (formerly the Police Chase OST mod): your own MP3/WAV chase music plays
//!   while you have a wanted level, picked by wanted stars from optional `low\`, `mid\`, `high\`
//!   subfolders, and fades out when you escape.
//!
//! Both play through one audio player (`player`). The chase has priority: phone music pauses for
//! the chase and carries on where it stopped. Each part has its own on/off switch in the menu.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

/// `viper::log!`, silent in host tests (no game to log to).
macro_rules! vlog {
    ($($arg:tt)*) => {{
        #[cfg(not(test))]
        viper::log!($($arg)*);
        #[cfg(test)]
        let _ = alloc::format!($($arg)*);
    }};
}

mod chase;
mod files;
mod hotkeys;
mod menu;
mod phone;
mod player;
mod prefs;
mod wardrobe;

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::{Chord, Flow, Game, GameEvent, Key, Mod};

use chase::Chase;
use files::Track;
use phone::{beep, Phone};
use player::SystemAudio;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(not(test))]
viper::register!(register);

/// Both parts, and who has the audio player.
pub struct App {
    pub phone: Phone,
    pub chase: Chase,
    /// Play / Pause and Next Track keys as the player reads them (their bindings, else the defaults).
    pub keys: (alloc::string::String, alloc::string::String),
}

impl App {
    fn new() -> Self {
        Self {
            phone: Phone::new(),
            chase: Chase::new(),
            keys: (hotkeys::pretty_key(prefs::DEFAULT_PLAY_PAUSE), hotkeys::pretty_key(prefs::DEFAULT_NEXT_TRACK)),
        }
    }

    /// The chase has the player while it plays; the phone gets it back afterwards.
    fn sync_audio(&mut self, g: &Game<'_>) {
        if self.chase.is_idle() {
            self.phone.release_audio(g);
        } else {
            self.phone.hold_audio();
        }
    }

    fn chase_tick(&mut self, g: &Game<'_>) {
        let wanted = g.player().and_then(|p| p.wanted_level()).unwrap_or(0);
        if self.chase.about_to_start(wanted) {
            self.phone.hold_audio();
        }
        self.chase.tick(g.now_ms(), wanted, &mut SystemAudio, &mut |m| {
            let _ = g.notify(m);
        });
        self.sync_audio(g);
    }

    fn phone_off_note(g: &Game<'_>) {
        let _ = g.notify("Vicefy: the phone player is off (turn it on in the Vicefy menu)");
    }

    fn play_pause(&mut self, g: &Game<'_>) {
        if !self.phone.enabled {
            return Self::phone_off_note(g);
        }
        self.phone.toggle_play_pause(g);
        prefs::save_phone(g, &self.phone);
    }

    /// Next Track: the next chase track while chase music plays (not while it fades out),
    /// otherwise the phone's next.
    fn next(&mut self, g: &Game<'_>) {
        if matches!(self.chase.phase, chase::Phase::Playing { .. }) {
            return self.chase_skip(g);
        }
        if !self.phone.enabled {
            return Self::phone_off_note(g);
        }
        self.phone.next_track(g);
        prefs::save_phone(g, &self.phone);
    }

    fn set_phone_enabled(&mut self, g: &Game<'_>, on: bool) {
        self.phone.enabled = on;
        if !on {
            self.phone.shutdown(g);
        }
        prefs::save_phone(g, &self.phone);
        beep(g, true);
    }

    fn set_chase_enabled(&mut self, g: &Game<'_>, on: bool) {
        self.chase.enabled = on;
        if !on {
            self.chase.begin_fade_out(g.now_ms(), &mut SystemAudio);
        }
        prefs::save_chase(g, &self.chase);
        beep(g, true);
    }

    fn chase_skip(&mut self, g: &Game<'_>) {
        self.phone.hold_audio();
        self.chase.skip(g.now_ms(), &mut SystemAudio, &mut |m| {
            let _ = g.notify(m);
        });
        self.sync_audio(g);
    }

    fn chase_test(&mut self, g: &Game<'_>) {
        if self.chase.is_testing() {
            self.chase.stop_with(&mut SystemAudio);
            let _ = g.notify("Vicefy: chase test stopped");
        } else {
            self.phone.hold_audio();
            self.chase.play_next(g.now_ms(), chase::HeatTier::General, true, false, &mut SystemAudio, &mut |m| {
                let _ = g.notify(m);
            });
        }
        self.sync_audio(g);
    }

    fn chase_preview(&mut self, g: &Game<'_>, track: Track) {
        self.phone.hold_audio();
        self.chase.start_track(g.now_ms(), track, chase::HeatTier::General, true, &mut SystemAudio, &mut |m| {
            let _ = g.notify(m);
        });
        self.sync_audio(g);
    }

    fn chase_reload(&mut self, g: &Game<'_>) {
        let n = self.chase.reload_library();
        let _ = g.notify(&format!("Vicefy: {n} chase track(s) in {}", self.chase.library.display_dir));
    }

    fn set_chase_volume(&mut self, g: &Game<'_>, v: u8) {
        self.chase.set_volume(v, &mut SystemAudio);
        prefs::save_chase(g, &self.chase);
        let _ = g.notify(&format!("Chase soundtrack volume: {}%", self.chase.volume));
    }
}

/// Puts headphones on or takes them off (outside any borrow of the state: the game may report
/// back at once).
pub(crate) fn toggle_headphones(shared: &Rc<RefCell<App>>, g: &Game<'_>) -> viper::Result<()> {
    let outfit = shared.borrow_mut().phone.prepare_headphones(g)?;
    let Some(outfit) = outfit else { return Ok(()) };
    let me = g.player()?;
    let done = shared.clone();
    let applied = outfit.apply(g, &me, move |g, res| {
        outfit.release(g);
        done.borrow_mut().phone.headphones_applied(g, res.is_ok());
        Ok(())
    });
    if applied.is_err() {
        outfit.release(g);
        shared.borrow_mut().phone.headphones_applied(g, false);
    }
    applied
}

fn register(m: &mut Mod) {
    m.author("VIper Community")
        .description("Phone music player (GTA VI radio stations, favorites, your own MP3/WAV files) and a chase soundtrack that plays your own music during police chases.");

    let config = prefs::ModConfig::read(m);
    let app = Rc::new(RefCell::new(App::new()));

    // One menu; the launcher assigns it a free F5-F12 key.
    m.mod_menu(menu::VicefyMenu::new(app.clone()));

    // The one-time move off the old Alt+P / Alt+N defaults runs before the keys are bound, so a
    // moved key works from this start on.
    let keys = hotkeys::load_and_migrate();
    {
        let label = |a: &str, d: &str| hotkeys::key_label(hotkeys::key_now(m, keys.as_ref(), a), d);
        app.borrow_mut().keys =
            (label(prefs::KEY_PLAY_PAUSE, prefs::DEFAULT_PLAY_PAUSE), label(prefs::KEY_NEXT_TRACK, prefs::DEFAULT_NEXT_TRACK));
    }

    let a = app.clone();
    hotkeys::action_now(m, keys.as_ref(), prefs::KEY_PLAY_PAUSE, Chord::new(Key::Numpad7), move |g| {
        a.borrow_mut().play_pause(g);
        Ok(())
    });
    let a = app.clone();
    hotkeys::action_now(m, keys.as_ref(), prefs::KEY_NEXT_TRACK, Chord::new(Key::Numpad8), move |g| {
        a.borrow_mut().next(g);
        Ok(())
    });

    // Chase soundtrack keys (unbound; Police Chase OST bindings carry over).
    let a = app.clone();
    m.unbound_action("chase_toggle", move |g| {
        let on = !a.borrow().chase.enabled;
        a.borrow_mut().set_chase_enabled(g, on);
        let _ = g.notify(if on { "Vicefy: chase soundtrack on" } else { "Vicefy: chase soundtrack off" });
        Ok(())
    });
    let a = app.clone();
    m.unbound_action("chase_next_track", move |g| {
        a.borrow_mut().chase_skip(g);
        Ok(())
    });
    let a = app.clone();
    m.unbound_action("chase_volume_up", move |g| {
        let v = a.borrow().chase.volume.saturating_add(10).min(100);
        a.borrow_mut().set_chase_volume(g, v);
        Ok(())
    });
    let a = app.clone();
    m.unbound_action("chase_volume_down", move |g| {
        let v = a.borrow().chase.volume.saturating_sub(10);
        a.borrow_mut().set_chase_volume(g, v);
        Ok(())
    });
    let a = app.clone();
    m.unbound_action("chase_reload_folder", move |g| {
        a.borrow_mut().chase_reload(g);
        Ok(())
    });

    // React at once to getting in or out of a vehicle (car stereo vs. headphones).
    let a = app.clone();
    m.on_game_event(move |g, ev| {
        if matches!(ev, GameEvent::EnteredVehicle { .. } | GameEvent::LeftVehicle { .. }) {
            a.borrow_mut().phone.tick(g);
        }
        Ok(())
    });

    let a = app.clone();
    m.on_start(move |g| {
        prefs::seed_keys(|_| Vec::new());
        let notice = prefs::prepare(g, &config);
        {
            let mut app = a.borrow_mut();
            let app = &mut *app;
            app.phone.headphone_hashes = wardrobe::load_headphone_hashes();
            prefs::load(g, &mut app.phone, &mut app.chase);
            let station = prefs::saved_station(g);
            app.phone.refresh_stations(g, station);
            app.phone.rescan_local_music();
            app.chase.seed_rng(g.now_ms());
            app.chase.reload_library();
            vlog!(
                "vicefy v{VERSION}: started (phone {}, stations {}, local tracks {}, headphone items {}; chase {}, {} track(s))",
                app.phone.enabled,
                app.phone.catalog.stations.len(),
                app.phone.local_tracks.len(),
                app.phone.headphone_hashes.len(),
                app.chase.enabled,
                app.chase.library.total(),
            );
        }
        if let Some(n) = notice {
            let _ = g.notify(&n);
        }
        let t = a.clone();
        g.every(chase::TICK_MS, move |g| {
            t.borrow_mut().chase_tick(g);
            Ok(Flow::Continue)
        });
        let t = a.clone();
        g.every(phone::POLL_INTERVAL_MS, move |g| {
            t.borrow_mut().phone.tick(g);
            // The radio started on foot: the game plays it only through headphones, so put them on.
            if t.borrow_mut().phone.take_radio_headphones_request() {
                let _ = g.notify("Vicefy: putting on headphones (on foot the game plays the radio only through them)");
                vlog!("vicefy: radio started on foot without headphones; putting headphones on");
                if let Err(e) = toggle_headphones(&t, g) {
                    vlog!("vicefy: headphones: {e:?}");
                }
            }
            Ok(Flow::Continue)
        });
        Ok(())
    });

    // Hot reload / unload: stop the music, unlock stations, clear the banner, end the audio thread.
    let a = app;
    m.on_unload(move |g| {
        {
            let mut app = a.borrow_mut();
            app.chase.stop_with(&mut SystemAudio);
            app.phone.shutdown(g);
        }
        player::shutdown();
        vlog!("vicefy v{VERSION}: unloaded");
        Ok(())
    });
}
