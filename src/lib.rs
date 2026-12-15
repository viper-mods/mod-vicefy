//! Vicefy (`viper_vicefy`): multi-station custom radio, 3D spatial car stereo, phone music player,
//! and police chase soundtrack for GTA VI.
//!
//! - **Custom Radio Stations**: every subfolder under `mods\viper-vicefy\stations\<Station Name>\`
//!   (and legacy subfolders under `mods\viper-vicefy\music\`) becomes a custom radio station
//!   (up to 64 stations), recursively scanning MP3, WAV, FLAC, OGG, M4A, `.m3u`/`.m3u8`/`.pls`
//!   playlists, and `stream.txt` live HTTP/HTTPS streams, with live continuous broadcast clocks,
//!   true shuffle-without-repeats, and automatic vanilla car radio muting.
//! - **Spatial 3D Car Stereo**: walk-away distance rolloff (`0–25 m`), equal-power stereo panning
//!   relative to the live camera, and real-time door/window low-pass muffling when stepping out of
//!   your vehicle with custom radio running.
//! - **Phone Player**: GTA VI radio stations (browse, favorite, focus the radio wheel, automatic
//!   headphones on foot) and flat local library, with Now Playing banner & auto-pause in cutscenes/water.
//! - **Chase Soundtrack**: wanted-level chase music with optional `low\`, `mid\`, `high\` heat-tier
//!   subfolders and smooth fade-out on escape.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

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
mod spatial;
mod stations;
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
            keys: (
                hotkeys::pretty_key(prefs::DEFAULT_PLAY_PAUSE),
                hotkeys::pretty_key(prefs::DEFAULT_NEXT_TRACK),
            ),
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
    /// otherwise the phone/custom station's next.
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

    fn next_custom_station(&mut self, g: &Game<'_>) {
        if !self.phone.enabled {
            return Self::phone_off_note(g);
        }
        self.phone.next_custom_station(g);
        prefs::save_phone(g, &self.phone);
    }

    fn prev_custom_station(&mut self, g: &Game<'_>) {
        if !self.phone.enabled {
            return Self::phone_off_note(g);
        }
        self.phone.prev_custom_station(g);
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
    m.author("VIper Community").description(
        "Multi-station custom radio with 3D spatial car stereo, phone music player (GTA VI stations, favorites, MP3/WAV/FLAC/OGG/M4A & live streams) and police chase soundtrack.",
    );

    let config = prefs::ModConfig::read(m);
    let app = Rc::new(RefCell::new(App::new()));

    // One menu; the launcher assigns it a free F5-F12 key.
    m.mod_menu(menu::VicefyMenu::new(app.clone()));

    let keys = hotkeys::load_and_migrate();
    {
        let label = |a: &str, d: &str| hotkeys::key_label(hotkeys::key_now(m, keys.as_ref(), a), d);
        app.borrow_mut().keys = (
            label(prefs::KEY_PLAY_PAUSE, prefs::DEFAULT_PLAY_PAUSE),
            label(prefs::KEY_NEXT_TRACK, prefs::DEFAULT_NEXT_TRACK),
        );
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

    // Custom station switching actions (bindable in the launcher's Key Bindings).
    let a = app.clone();
    m.unbound_action("vicefy_next_station", move |g| {
        a.borrow_mut().next_custom_station(g);
        Ok(())
    });
    let a = app.clone();
    m.unbound_action("vicefy_prev_station", move |g| {
        a.borrow_mut().prev_custom_station(g);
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

    // React at once to getting in or out of a vehicle (car stereo vs. spatial outside / headphones).
    let a = app.clone();
    m.on_game_event(move |g, ev| {
        if matches!(ev, GameEvent::EnteredVehicle { .. } | GameEvent::LeftVehicle { .. }) {
            let mut app = a.borrow_mut();
            app.phone.tick(g);
            app.phone.tick_spatial(g);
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
            let custom_name = prefs::saved_custom_station(g);
            app.phone.refresh_stations(g, station);
            app.phone.rescan_local_music();
            app.phone.rescan_custom_stations(g.now_ms(), custom_name.as_deref());
            app.chase.seed_rng(g.now_ms());
            app.chase.reload_library();
            vlog!(
                "vicefy v{VERSION}: started (phone {}, radio stations {}, custom stations {} [{} tracks], local tracks {}, spatial {}, live_clock {}, headphones {}; chase {}, {} track(s))",
                app.phone.enabled,
                app.phone.catalog.stations.len(),
                app.phone.custom_stations.len(),
                app.phone.total_custom_tracks(),
                app.phone.local_tracks.len(),
                app.phone.spatial_car_stereo,
                app.phone.live_radio_clock,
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
        g.every(phone::SPATIAL_INTERVAL_MS, move |g| {
            t.borrow_mut().phone.tick_spatial(g);
            Ok(Flow::Continue)
        });
        let t = a.clone();
        g.every(phone::POLL_INTERVAL_MS, move |g| {
            t.borrow_mut().phone.tick(g);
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
