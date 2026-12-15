//! The Vicefy menu: Phone Player (Custom Radio Stations, GTA VI Radio Stations, Favorites,
//! Local Library, Phone Options) and Chase Soundtrack, each with its own on/off switch.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Game, Result};

use crate::chase;
use crate::phone::{beep, resolve_station_name, PauseReason, PlaybackState, SourceMode};
use crate::player;
use crate::prefs;
use crate::stations;
use crate::{App, VERSION};

const PAGE_MAIN: u32 = 0;
const PAGE_STATIONS: u32 = 1;
const PAGE_FAVORITES: u32 = 2;
const PAGE_LOCAL: u32 = 3;
const PAGE_PHONE_OPTIONS: u32 = 4;
const PAGE_CUSTOM_STATIONS: u32 = 5;
const PAGE_CUSTOM_TRACKS: u32 = 6;
const PAGE_CHASE: u32 = 10;
const PAGE_CHASE_VOLUME: u32 = 11;
const PAGE_CHASE_FADE: u32 = 12;
const PAGE_CHASE_TRACKS: u32 = 13;

const CHASE_VOLUMES: &[u8] = &[0, 15, 30, 50, 65, 80, 90, 100];
const CHASE_FADES_MS: &[u64] = &[0, 500, 1000, 2000, 2500, 4000, 6000, 8000];
const REFRESH_MS: u64 = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainRow {
    PhoneOn,
    Status,
    PlayPause,
    Next,
    CustomStations,
    Stations,
    Favorites,
    Local,
    PhoneOptions,
    ChaseOn,
    Chase,
}

// Custom stations page header rows.
const CS_PREV: usize = 0;
const CS_NEXT: usize = 1;
const CS_LIVE_CLOCK: usize = 2;
const CS_SHUFFLE: usize = 3;
const CS_SPATIAL: usize = 4;
const CS_KEEP_CAR: usize = 5;
const CS_BROWSE_TRACKS: usize = 6;
const CS_RESCAN: usize = 7;
const CS_LIST_START: usize = 8;

// Chase page rows.
const C_STATUS: usize = 0;
const C_SKIP: usize = 1;
const C_TEST: usize = 2;
const C_VOLUME: usize = 3;
const C_FADE: usize = 4;
const C_SHUFFLE: usize = 5;
const C_TIERS: usize = 6;
const C_TOASTS: usize = 7;
const C_TRACKS: usize = 8;
const C_RELOAD: usize = 9;
const C_FOLDER: usize = 10;

// Phone options rows.
const P_EQUIP: usize = 0;
const P_REQ_HP: usize = 1;
const P_HUD: usize = 2;
const P_AUTO_PAUSE: usize = 3;
const P_LIVE_CLOCK: usize = 4;
const P_SPATIAL: usize = 5;
const P_KEEP_CAR: usize = 6;

pub struct VicefyMenu {
    app: Rc<RefCell<App>>,
    layout: Vec<MainRow>,
    custom_track_browse: Vec<usize>,
    refreshed_ms: u64,
}

fn layout(app: &App) -> Vec<MainRow> {
    use MainRow::*;
    let mut rows = vec![PhoneOn];
    if app.phone.enabled {
        rows.extend([Status, PlayPause, Next, CustomStations, Stations, Favorites, Local, PhoneOptions]);
    }
    rows.extend([ChaseOn, Chase]);
    rows
}

fn fade_label(ms: u64) -> String {
    format!("{}.{}s", ms / 1000, ms % 1000 / 100)
}

fn set_rows(menu: &mut Menu, page: Page) {
    if let Some(cur) = menu.page_mut() {
        cur.set_rows(page.rows);
    }
}

impl VicefyMenu {
    pub fn new(app: Rc<RefCell<App>>) -> Self {
        Self { app, layout: Vec::new(), custom_track_browse: Vec::new(), refreshed_ms: 0 }
    }

    fn main_page(&mut self, g: &Game<'_>) -> Page {
        let app = self.app.borrow();
        self.layout = layout(&app);
        let (p, c) = (&app.phone, &app.chase);
        let rows = self
            .layout
            .iter()
            .map(|row| match row {
                MainRow::PhoneOn => Row::toggle("Phone Player", p.enabled).description(
                    "Multi-station custom radio, GTA VI stations, favorites, and your own music/streams.",
                ),
                MainRow::Status => {
                    let title = p.active_title(g);
                    let label = if p.playback.is_playing() {
                        format!("Now Playing: {title}")
                    } else {
                        format!("Paused: {title}")
                    };
                    let detail = match p.playback {
                        PlaybackState::Playing if p.held && p.source.uses_external_audio() => {
                            String::from("AFTER CHASE")
                        }
                        PlaybackState::Playing if p.is_outside_car_stereo() => {
                            if let Some(d) = p.spatial_tracker.last_dsp {
                                if d.muffled {
                                    format!("3D MUFFLED {:.0}m", d.distance_m)
                                } else {
                                    format!("3D CAR {:.0}m", d.distance_m)
                                }
                            } else {
                                String::from("3D CAR")
                            }
                        }
                        PlaybackState::Playing if player::is_connecting() => String::from("CONNECTING"),
                        PlaybackState::Playing if p.last_in_vehicle => String::from("PLAYING [CAR]"),
                        PlaybackState::Playing if p.last_wearing_headphones => String::from("PLAYING [HP]"),
                        PlaybackState::Playing => String::from("PLAYING"),
                        PlaybackState::Paused(PauseReason::NoHeadphones) => String::from("NEED HP"),
                        PlaybackState::Paused(PauseReason::Environment) => String::from("AUTO-PAUSED"),
                        PlaybackState::Paused(PauseReason::Manual) | PlaybackState::Stopped => String::from("PAUSED"),
                    };
                    Row::action(label).detail(detail).description("Select to show the Now Playing banner.")
                }
                MainRow::PlayPause => Row::action("Play / Pause")
                    .detail(app.keys.0.clone())
                    .description("Play or pause the phone player (rebindable: vicefy_play_pause)."),
                MainRow::Next => Row::action(if p.source == SourceMode::Radio { "Next Station" } else { "Next Track" })
                    .detail(app.keys.1.clone())
                    .description(
                        "Custom stations / local music: next shuffled track. Built-in radio: next station. Chase: next chase track.",
                    ),
                MainRow::CustomStations => {
                    let n = p.custom_stations.len();
                    let detail = if p.source == SourceMode::CustomStation {
                        p.current_custom_station()
                            .map(|s| format!("{} ({n})", s.name))
                            .unwrap_or_else(|| format!("{n} stations"))
                    } else {
                        format!("{n} station{}", if n == 1 { "" } else { "s" })
                    };
                    Row::submenu("Custom Radio Stations").detail(detail).description(format!(
                        "Subfolder stations in {} (MP3/WAV/FLAC/OGG/M4A, .m3u/.pls & stream.txt).",
                        p.stations_dir_display()
                    ))
                }
                MainRow::Stations => Row::submenu("Browse Radio Stations")
                    .detail(format!("{}", p.catalog.stations.len()))
                    .description("Tune to any unlocked GTA VI radio station and favorite it."),
                MainRow::Favorites => Row::submenu("Favorites")
                    .detail(format!("{}", p.favorites.hashes.len()))
                    .description("Your saved stations."),
                MainRow::Local => Row::submenu("Local Music Library")
                    .detail(format!("{} tracks", p.local_tracks.len()))
                    .description(format!(
                        "Audio files & playlists in {}, on foot or in vehicles.",
                        p.local_dir_display()
                    )),
                MainRow::PhoneOptions => Row::submenu("Phone Options")
                    .description("Headphones, 3D car stereo, live radio clock, Now Playing banner and auto-pause."),
                MainRow::ChaseOn => Row::toggle("Chase Soundtrack", c.enabled)
                    .description("Your own chase music plays while you have a wanted level and fades out when you escape."),
                MainRow::Chase => {
                    let (label, _) = c.status();
                    Row::submenu("Chase Soundtrack Settings")
                        .detail(label)
                        .description(format!("Tracks from {}.", c.library.display_dir))
                }
            })
            .collect();
        Page::new(PAGE_MAIN, format!("Vicefy v{VERSION}"), rows)
    }

    fn custom_stations_page(&self) -> Page {
        let app = self.app.borrow();
        let p = &app.phone;
        let cur_name = p
            .current_custom_station()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| String::from("None"));
        let cur_tracks = p.current_custom_station().map_or(0, |s| s.track_count());
        let folder = p.stations_dir_display();

        let mut rows = vec![
            Row::action("Previous Custom Station")
                .detail(cur_name.clone())
                .description("Switch to the previous custom radio station (bindable: vicefy_prev_station)."),
            Row::action("Next Custom Station")
                .detail(format!("{} total", p.custom_stations.len()))
                .description("Switch to the next custom radio station (bindable: vicefy_next_station)."),
            Row::toggle("Live Radio Clock", p.live_radio_clock).description(
                "Stations advance continuously in real time so tuning back picks up mid-track like live radio.",
            ),
            Row::toggle("Shuffle Station Tracks", p.custom_shuffle)
                .description("Shuffle-without-repeats plays every track in a station before repeating."),
            Row::toggle("3D Car Stereo & Muffling", p.spatial_car_stereo).description(
                "Smooth walk-away distance fade (0–25 m), stereo panning, and closed-door muffling outside your car.",
            ),
            Row::toggle("Keep Car Radio On After Exit", p.keep_car_radio_on_exit)
                .description("Keep your custom station playing from the car when you step out."),
            Row::submenu("Browse Current Station Tracks")
                .detail(format!("{cur_tracks}"))
                .description(format!("Pick any track or stream inside {cur_name}.")),
            Row::action("Rescan Custom Stations")
                .detail(format!("{} • {}", p.custom_stations.len(), player::backend_name()))
                .description(format!(
                    "Scan {folder}\\<Station Name>\\ (and subfolders in music\\) for MP3, WAV, FLAC, OGG, M4A, .m3u/.pls & stream.txt."
                )),
        ];

        if p.custom_stations.is_empty() {
            rows.push(
                Row::action(format!("Create folders in {folder}"))
                    .description("Each subfolder becomes a station (supports MP3/WAV/FLAC/OGG/M4A, .m3u/.pls and stream.txt)."),
            );
        } else {
            for (i, st) in p.custom_stations.iter().enumerate() {
                let active = p.source == SourceMode::CustomStation && p.custom_station_idx == i;
                let detail = if active && p.playback.is_playing() {
                    format!("playing • {}", stations::station_detail(st))
                } else if active {
                    format!("tuned • {}", stations::station_detail(st))
                } else {
                    stations::station_detail(st)
                };
                rows.push(
                    Row::action(st.name.clone())
                        .detail(detail)
                        .description(format!("Tune to {} (mutes vanilla car radio cleanly while in a vehicle).", st.name)),
                );
            }
        }
        Page::new(PAGE_CUSTOM_STATIONS, "Vicefy — Custom Stations", rows)
    }

    fn custom_track_rows(&mut self, query: &str) -> Vec<Row> {
        let app = self.app.borrow();
        let p = &app.phone;
        let q = query.trim().to_ascii_lowercase();
        self.custom_track_browse.clear();
        let Some(st) = p.current_custom_station() else {
            return vec![Row::action("No custom station selected").detail("0")];
        };
        let mut rows = Vec::new();
        for (i, t) in st.tracks.iter().enumerate() {
            if !q.is_empty() && !t.title.to_ascii_lowercase().contains(&q) {
                continue;
            }
            self.custom_track_browse.push(i);
            let playing = p.source == SourceMode::CustomStation
                && p.custom_track_idx == i
                && p.playback.is_playing();
            let detail = match (playing, t.is_url()) {
                (true, true) => "live",
                (true, false) => "playing",
                (false, true) => "stream",
                (false, false) => "",
            };
            rows.push(Row::action(t.title.clone()).detail(detail).description(t.path.clone()));
        }
        if rows.is_empty() {
            rows.push(Row::action("No matching tracks").detail("0"));
        }
        rows
    }

    fn stations_page(&self, g: &Game<'_>) -> Page {
        let mut app = self.app.borrow_mut();
        let p = &mut app.phone;
        p.refresh_stations(g, None);
        let current = p.catalog.current().map(|s| s.hash);
        let fav = current.is_some_and(|h| p.favorites.contains(h));
        let mut rows = vec![
            Row::action(if fav { "Unfavorite Current Station" } else { "Favorite Current Station" })
                .detail(if fav { "★" } else { "☆" })
                .description("Add or remove the active station from Vicefy Favorites."),
            Row::action("Restore All Radio Stations")
                .detail(format!("{} locked", p.locked_by_us.len()))
                .description("Unlock every station Vicefy locked to focus or mute the radio wheel."),
        ];
        for s in &p.catalog.stations {
            let detail = match (current == Some(s.hash) && p.source == SourceMode::Radio, p.favorites.contains(s.hash)) {
                (true, true) => "★ playing",
                (true, false) => "playing",
                (false, true) => "★",
                (false, false) => "",
            };
            rows.push(Row::action(s.name.clone()).detail(detail).description("Tune Vicefy to this GTA VI radio station."));
        }
        Page::new(PAGE_STATIONS, "Vicefy — Radio Stations", rows)
    }

    fn favorites_page(&self, g: &Game<'_>) -> Page {
        let app = self.app.borrow();
        let p = &app.phone;
        let current = p.catalog.current().map(|s| s.hash);
        let mut rows = Vec::new();
        if p.favorites.hashes.is_empty() {
            rows.push(
                Row::action("No favorite stations yet")
                    .description("Open Browse Radio Stations and select Favorite Current Station."),
            );
        } else {
            for &h in &p.favorites.hashes {
                let name = p
                    .catalog
                    .stations
                    .iter()
                    .find(|s| s.hash == h)
                    .map_or_else(|| resolve_station_name(g, h), |s| s.name.clone());
                rows.push(
                    Row::action(name)
                        .detail(if current == Some(h) && p.source == SourceMode::Radio { "playing" } else { "★" })
                        .description("Tune Vicefy to this favorite station."),
                );
            }
            rows.push(Row::action("Clear All Favorites").description("Remove all saved stations from Vicefy Favorites."));
        }
        Page::new(PAGE_FAVORITES, "Vicefy — Favorites", rows)
    }

    fn local_page(&self) -> Page {
        let app = self.app.borrow();
        let p = &app.phone;
        let folder = p.local_dir_display();
        let mut rows = vec![
            Row::action("Rescan Music Folder")
                .detail(format!("{} found", p.local_tracks.len()))
                .description(format!("Scan {folder} for MP3, WAV, FLAC, OGG, M4A, playlists and streams.")),
            Row::action("Custom / Local Volume")
                .detail(format!("{}%", p.volume))
                .description("Cycle the master volume for custom stations and local tracks."),
        ];
        if p.local_tracks.is_empty() {
            rows.push(
                Row::action(format!("Drop audio files in {folder}"))
                    .description("Supports MP3, WAV, FLAC, OGG, M4A, .m3u/.pls and stream.txt."),
            );
        }
        for (i, t) in p.local_tracks.iter().enumerate() {
            let playing = p.source == SourceMode::Local && p.local_idx == i && p.playback.is_playing();
            rows.push(
                Row::action(t.title.clone())
                    .detail(if playing { "playing" } else { "" })
                    .description("Play this local track on Vicefy."),
            );
        }
        Page::new(PAGE_LOCAL, "Vicefy — Local Library", rows)
    }

    fn phone_options_page(&self) -> Page {
        let app = self.app.borrow();
        let p = &app.phone;
        let hp = if p.last_wearing_headphones {
            "Wearing"
        } else if p.headphone_hashes.is_empty() {
            "N/A"
        } else {
            "Off"
        };
        Page::new(
            PAGE_PHONE_OPTIONS,
            "Vicefy — Phone Options",
            vec![
                Row::action("Equip / Toggle Headphones")
                    .detail(hp)
                    .description("Put GTA VI headphones on or take them off."),
                Row::toggle("Require Headphones / AirPods", p.require_headphones)
                    .description("On foot, play only while wearing headphones (car stereo always works)."),
                Row::toggle("Now Playing HUD", p.now_playing_hud)
                    .description("Show the phone-style Now Playing banner when the track or station changes."),
                Row::toggle("Auto-Pause in Cutscenes / Water", p.auto_pause_env)
                    .description("Pause during cutscenes and while swimming."),
                Row::toggle("Live Radio Clock", p.live_radio_clock)
                    .description("Custom stations advance continuously in real time like broadcast radio."),
                Row::toggle("3D Car Stereo & Muffling", p.spatial_car_stereo)
                    .description("Walk-away distance fade (0–25 m), stereo pan, and door/window muffling."),
                Row::toggle("Keep Car Radio On After Exit", p.keep_car_radio_on_exit)
                    .description("Keep custom radio playing from your car after stepping out."),
            ],
        )
    }

    fn chase_page(&self) -> Page {
        let app = self.app.borrow();
        let c = &app.chase;
        let (status, detail) = c.status();
        let n = c.library.total();
        let testing = c.is_testing();
        let folder = &c.library.display_dir;
        Page::new(
            PAGE_CHASE,
            "Vicefy — Chase Soundtrack",
            vec![
                Row::action(status).detail(detail).description(format!("Folder: {folder}")),
                Row::action("Skip Track")
                    .detail(if c.is_idle() { "Idle" } else { "Next" })
                    .description("Jump to another chase track now."),
                Row::action(if testing { "Stop Test Playback" } else { "Test Playback" })
                    .detail(if testing { "Playing" } else { "Preview" })
                    .description("Hear your chase music now, without a wanted level."),
                Row::submenu("Volume")
                    .detail(format!("{}%", c.volume))
                    .description("Chase music volume."),
                Row::submenu("Fade-Out Duration")
                    .detail(fade_label(c.fade_out_ms))
                    .description("How long the music fades out after you escape."),
                Row::toggle("Shuffle", c.shuffle).description("Random order (On) or alphabetical (Off)."),
                Row::toggle("Heat-Tier Subfolders", c.heat_tiers)
                    .description("Use low\\ (1-2 stars), mid\\ (3) and high\\ (4+) subfolders when they have tracks."),
                Row::toggle("Track Notifications", c.toasts)
                    .description("Show the track name when chase music starts."),
                Row::submenu("Browse Tracks")
                    .detail(format!("{n}"))
                    .description("List the chase tracks and preview any of them."),
                Row::action("Reload Music Folder")
                    .detail(format!("{n} found"))
                    .description("Rescan the chase folder for audio files."),
                Row::action("Music Folder")
                    .detail(folder.clone())
                    .description("Put MP3/WAV/FLAC/OGG/M4A files here, or change the folder in the VIper launcher."),
            ],
        )
    }

    fn chase_volume_page(&self) -> Page {
        let v = self.app.borrow().chase.volume;
        let rows = CHASE_VOLUMES
            .iter()
            .map(|&p| Row::action(format!("{p}%")).detail(if p == v { "Current" } else { "" }))
            .collect();
        Page::new(PAGE_CHASE_VOLUME, "Chase Volume", rows)
    }

    fn chase_fade_page(&self) -> Page {
        let f = self.app.borrow().chase.fade_out_ms;
        let rows = CHASE_FADES_MS
            .iter()
            .map(|&ms| {
                Row::action(if ms == 0 {
                    "No fade".into()
                } else {
                    format!("{} seconds", fade_label(ms).trim_end_matches('s'))
                })
                .detail(if ms == f { "Current" } else { "" })
            })
            .collect();
        Page::new(PAGE_CHASE_FADE, "Fade-Out Duration", rows)
    }

    fn chase_track_rows(&self, query: &str) -> Vec<Row> {
        let mut app = self.app.borrow_mut();
        let c = &mut app.chase;
        let q = query.trim().to_ascii_lowercase();
        c.browse.clear();
        let mut rows = Vec::new();
        for (i, t) in c.library.all.iter().enumerate() {
            if !q.is_empty() && !t.title.to_ascii_lowercase().contains(&q) {
                continue;
            }
            c.browse.push(i);
            let playing = c.current.as_ref().is_some_and(|cur| cur.path.eq_ignore_ascii_case(&t.path));
            rows.push(
                Row::action(t.title.clone())
                    .detail(if playing { "Playing" } else { "" })
                    .description(t.path.clone()),
            );
        }
        if rows.is_empty() {
            rows.push(
                Row::action("No tracks found")
                    .detail("0")
                    .description(format!("Add audio files to {}", c.library.display_dir)),
            );
        }
        rows
    }

    fn refresh(&mut self, g: &Game<'_>, menu: &mut Menu) {
        let Some(id) = menu.page().map(|p| p.id) else { return };
        let page = match id {
            PAGE_MAIN => self.main_page(g),
            PAGE_CUSTOM_STATIONS => self.custom_stations_page(),
            PAGE_CHASE => self.chase_page(),
            PAGE_LOCAL => self.local_page(),
            PAGE_PHONE_OPTIONS => self.phone_options_page(),
            _ => return,
        };
        set_rows(menu, page);
    }

    fn main_event(&mut self, g: &Game<'_>, menu: &mut Menu, row: MainRow, on: Option<bool>) {
        let app_rc = self.app.clone();
        match row {
            MainRow::PhoneOn => {
                let mut app = app_rc.borrow_mut();
                let on = on.unwrap_or(!app.phone.enabled);
                app.set_phone_enabled(g, on);
                drop(app);
                let _ = g.notify(if on { "Vicefy: phone player on" } else { "Vicefy: phone player off" });
            }
            MainRow::ChaseOn => {
                let on = on.unwrap_or(!app_rc.borrow().chase.enabled);
                app_rc.borrow_mut().set_chase_enabled(g, on);
                let _ = g.notify(if on { "Vicefy: chase soundtrack on" } else { "Vicefy: chase soundtrack off" });
            }
            MainRow::Status => {
                let mut app = app_rc.borrow_mut();
                let _ = app.phone.current_gate(g);
                app.phone.show_hud(g);
                beep(g, true);
            }
            MainRow::PlayPause => app_rc.borrow_mut().play_pause(g),
            MainRow::Next => app_rc.borrow_mut().next(g),
            MainRow::CustomStations => {
                menu.push(self.custom_stations_page());
                return;
            }
            MainRow::Stations => {
                let page = self.stations_page(g);
                menu.push(page);
                return;
            }
            MainRow::Favorites => {
                menu.push(self.favorites_page(g));
                return;
            }
            MainRow::Local => {
                menu.push(self.local_page());
                return;
            }
            MainRow::PhoneOptions => {
                menu.push(self.phone_options_page());
                return;
            }
            MainRow::Chase => {
                menu.push(self.chase_page());
                return;
            }
        }
        let page = self.main_page(g);
        set_rows(menu, page);
    }

    fn custom_stations_event(&mut self, g: &Game<'_>, menu: &mut Menu, row: usize, on: Option<bool>) {
        let app_rc = self.app.clone();
        match row {
            CS_PREV => {
                let mut app = app_rc.borrow_mut();
                app.phone.prev_custom_station(g);
                prefs::save_phone(g, &app.phone);
            }
            CS_NEXT => {
                let mut app = app_rc.borrow_mut();
                app.phone.next_custom_station(g);
                prefs::save_phone(g, &app.phone);
            }
            CS_LIVE_CLOCK | CS_SHUFFLE | CS_SPATIAL | CS_KEEP_CAR => {
                let mut app = app_rc.borrow_mut();
                let p = &mut app.phone;
                match row {
                    CS_LIVE_CLOCK => p.live_radio_clock = on.unwrap_or(!p.live_radio_clock),
                    CS_SHUFFLE => p.custom_shuffle = on.unwrap_or(!p.custom_shuffle),
                    CS_SPATIAL => p.spatial_car_stereo = on.unwrap_or(!p.spatial_car_stereo),
                    _ => p.keep_car_radio_on_exit = on.unwrap_or(!p.keep_car_radio_on_exit),
                }
                prefs::save_phone(g, p);
                p.tick_spatial(g);
                beep(g, true);
            }
            CS_BROWSE_TRACKS => {
                let title = app_rc
                    .borrow()
                    .phone
                    .current_custom_station()
                    .map(|s| format!("Station — {}", s.name))
                    .unwrap_or_else(|| String::from("Station Tracks"));
                let rows = self.custom_track_rows("");
                menu.push(Page::new(PAGE_CUSTOM_TRACKS, title, rows).with_search());
                return;
            }
            CS_RESCAN => {
                let (st_count, tr_count) = {
                    let mut app = app_rc.borrow_mut();
                    let n = app.phone.rescan_custom_stations(g.now_ms(), None);
                    app.phone.rescan_local_music();
                    (n, app.phone.total_custom_tracks())
                };
                beep(g, true);
                let _ = g.notify(&format!("Vicefy: Found {st_count} custom station(s), {tr_count} track(s)"));
            }
            idx if idx >= CS_LIST_START => {
                let st_idx = idx - CS_LIST_START;
                let mut app = app_rc.borrow_mut();
                if st_idx < app.phone.custom_stations.len() {
                    app.phone.play_custom_station(g, st_idx, None);
                    prefs::save_phone(g, &app.phone);
                } else {
                    beep(g, false);
                }
            }
            _ => {}
        }
        set_rows(menu, self.custom_stations_page());
    }

    fn chase_event(&mut self, g: &Game<'_>, menu: &mut Menu, row: usize, on: Option<bool>) {
        let app_rc = self.app.clone();
        match row {
            C_STATUS => {
                let msg = {
                    let c = &app_rc.borrow().chase;
                    format!("Chase soundtrack: {} track(s) in {}", c.library.total(), c.library.display_dir)
                };
                let _ = g.notify(&msg);
            }
            C_SKIP => app_rc.borrow_mut().chase_skip(g),
            C_TEST => app_rc.borrow_mut().chase_test(g),
            C_VOLUME => {
                menu.push(self.chase_volume_page());
                return;
            }
            C_FADE => {
                menu.push(self.chase_fade_page());
                return;
            }
            C_SHUFFLE | C_TIERS | C_TOASTS => {
                let mut app = app_rc.borrow_mut();
                let c = &mut app.chase;
                let flag = match row {
                    C_SHUFFLE => &mut c.shuffle,
                    C_TIERS => &mut c.heat_tiers,
                    _ => &mut c.toasts,
                };
                *flag = on.unwrap_or(!*flag);
                prefs::save_chase(g, &app.chase);
            }
            C_TRACKS => {
                let rows = self.chase_track_rows("");
                menu.push(Page::new(PAGE_CHASE_TRACKS, "Chase Tracks", rows).with_search());
                return;
            }
            C_RELOAD => app_rc.borrow_mut().chase_reload(g),
            C_FOLDER => {
                let msg = format!("Chase music folder: {}", app_rc.borrow().chase.library.display_dir);
                let _ = g.notify(&msg);
            }
            _ => {}
        }
        set_rows(menu, self.chase_page());
    }
}

impl MenuHandler for VicefyMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        {
            let mut app = self.app.borrow_mut();
            let _ = app.phone.current_gate(g);
            if app.phone.catalog.stations.is_empty() {
                app.phone.refresh_stations(g, None);
            }
        }
        self.refreshed_ms = g.now_ms();
        Ok(self.main_page(g))
    }

    fn tick(&mut self, g: &Game<'_>, menu: &mut Menu) {
        let now = g.now_ms();
        if now.saturating_sub(self.refreshed_ms) >= REFRESH_MS {
            self.refreshed_ms = now;
            if matches!(menu.page().map(|p| p.id), Some(PAGE_MAIN | PAGE_CHASE | PAGE_CUSTOM_STATIONS)) {
                self.refresh(g, menu);
            }
        }
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let app_rc = self.app.clone();
        match event {
            Event::Selected { page: PAGE_MAIN, row } | Event::Toggled { page: PAGE_MAIN, row, .. } => {
                let on = if let Event::Toggled { on, .. } = event { Some(on) } else { None };
                if let Some(&r) = self.layout.get(row) {
                    self.main_event(g, menu, r, on);
                }
            }

            Event::Selected { page: PAGE_CUSTOM_STATIONS, row }
            | Event::Toggled { page: PAGE_CUSTOM_STATIONS, row, .. } => {
                let on = if let Event::Toggled { on, .. } = event { Some(on) } else { None };
                self.custom_stations_event(g, menu, row, on);
            }

            Event::Search { page: PAGE_CUSTOM_TRACKS, text } => {
                let rows = self.custom_track_rows(&text);
                set_rows(menu, Page::new(PAGE_CUSTOM_TRACKS, "", rows));
            }
            Event::Selected { page: PAGE_CUSTOM_TRACKS, row } => {
                if let Some(&track_idx) = self.custom_track_browse.get(row) {
                    {
                        let mut app = app_rc.borrow_mut();
                        let st_idx = app.phone.custom_station_idx;
                        app.phone.play_custom_station(g, st_idx, Some(track_idx));
                        prefs::save_phone(g, &app.phone);
                    }
                    let q = menu.page().and_then(|p| p.search.clone()).unwrap_or_default();
                    let rows = self.custom_track_rows(&q);
                    set_rows(menu, Page::new(PAGE_CUSTOM_TRACKS, "", rows));
                }
            }

            Event::Selected { page: PAGE_PHONE_OPTIONS, row: P_EQUIP } => {
                let _ = crate::toggle_headphones(&app_rc, g);
                set_rows(menu, self.phone_options_page());
            }
            Event::Toggled { page: PAGE_PHONE_OPTIONS, row, on } => {
                {
                    let mut app = app_rc.borrow_mut();
                    match row {
                        P_REQ_HP => {
                            app.phone.require_headphones = on;
                            let _ = g.notify(if on {
                                "Vicefy: Headphones / AirPods required on foot"
                            } else {
                                "Vicefy: Headphones requirement Off"
                            });
                        }
                        P_HUD => {
                            app.phone.now_playing_hud = on;
                            if on {
                                app.phone.show_hud(g);
                            } else {
                                app.phone.clear_hud(g);
                            }
                        }
                        P_AUTO_PAUSE => app.phone.auto_pause_env = on,
                        P_LIVE_CLOCK => app.phone.live_radio_clock = on,
                        P_SPATIAL => app.phone.spatial_car_stereo = on,
                        P_KEEP_CAR => app.phone.keep_car_radio_on_exit = on,
                        _ => {}
                    }
                    prefs::save_phone(g, &app.phone);
                    app.phone.tick(g);
                    app.phone.tick_spatial(g);
                }
                beep(g, true);
                set_rows(menu, self.phone_options_page());
            }

            Event::Selected { page: PAGE_STATIONS, row } => {
                {
                    let mut app = app_rc.borrow_mut();
                    match row {
                        0 => match app.phone.catalog.current().cloned() {
                            Some(cur) => {
                                let added = app.phone.favorites.toggle(cur.hash);
                                beep(g, true);
                                let _ = g.notify(&format!(
                                    "Vicefy: {} {}",
                                    if added { "Favorited" } else { "Removed" },
                                    cur.name
                                ));
                            }
                            None => beep(g, false),
                        },
                        1 => {
                            app.phone.restore_locked_stations(g);
                            beep(g, true);
                            let _ = g.notify("Vicefy: Restored all radio stations");
                        }
                        _ => {
                            if let Some(h) = app.phone.catalog.stations.get(row - 2).map(|s| s.hash) {
                                app.phone.play_station(g, h);
                            }
                        }
                    }
                    prefs::save_phone(g, &app.phone);
                }
                set_rows(menu, self.stations_page(g));
            }

            Event::Selected { page: PAGE_FAVORITES, row } => {
                {
                    let mut app = app_rc.borrow_mut();
                    let n = app.phone.favorites.hashes.len();
                    if n == 0 {
                        beep(g, false);
                    } else if row == n {
                        app.phone.favorites.hashes.clear();
                        beep(g, true);
                        let _ = g.notify("Vicefy: Cleared favorites");
                    } else if let Some(h) = app.phone.favorites.hashes.get(row).copied() {
                        app.phone.play_station(g, h);
                    }
                    prefs::save_phone(g, &app.phone);
                }
                set_rows(menu, self.favorites_page(g));
            }

            Event::Selected { page: PAGE_LOCAL, row } => {
                {
                    let mut app = app_rc.borrow_mut();
                    match row {
                        0 => {
                            app.phone.rescan_local_music();
                            app.phone.rescan_custom_stations(g.now_ms(), None);
                            beep(g, true);
                            let _ = g.notify(&format!(
                                "Vicefy: Found {} local track(s), {} custom station(s)",
                                app.phone.local_tracks.len(),
                                app.phone.custom_stations.len()
                            ));
                        }
                        1 => {
                            let v = app.phone.cycle_volume();
                            prefs::save_phone(g, &app.phone);
                            beep(g, true);
                            let _ = g.notify(&format!("Vicefy Volume: {v}%"));
                        }
                        _ if app.phone.local_tracks.is_empty() => beep(g, false),
                        _ => app.phone.play_local_index(g, row - 2),
                    }
                }
                set_rows(menu, self.local_page());
            }

            Event::Selected { page: PAGE_CHASE, row } | Event::Toggled { page: PAGE_CHASE, row, .. } => {
                let on = if let Event::Toggled { on, .. } = event { Some(on) } else { None };
                self.chase_event(g, menu, row, on);
            }
            Event::Selected { page: PAGE_CHASE_VOLUME, row } => {
                if let Some(&v) = CHASE_VOLUMES.get(row) {
                    app_rc.borrow_mut().set_chase_volume(g, v);
                    set_rows(menu, self.chase_volume_page());
                }
            }
            Event::Selected { page: PAGE_CHASE_FADE, row } => {
                if let Some(&ms) = CHASE_FADES_MS.get(row) {
                    {
                        let mut app = app_rc.borrow_mut();
                        app.chase.fade_out_ms = ms.min(chase::MAX_FADE_MS);
                        prefs::save_chase(g, &app.chase);
                    }
                    set_rows(menu, self.chase_fade_page());
                }
            }
            Event::Search { page: PAGE_CHASE_TRACKS, text } => {
                let rows = self.chase_track_rows(&text);
                set_rows(menu, Page::new(PAGE_CHASE_TRACKS, "", rows));
            }
            Event::Selected { page: PAGE_CHASE_TRACKS, row } => {
                let track = {
                    let app = app_rc.borrow();
                    app.chase.browse.get(row).and_then(|&i| app.chase.library.all.get(i).cloned())
                };
                if let Some(t) = track {
                    app_rc.borrow_mut().chase_preview(g, t);
                    let q = menu.page().and_then(|p| p.search.clone()).unwrap_or_default();
                    let rows = self.chase_track_rows(&q);
                    set_rows(menu, Page::new(PAGE_CHASE_TRACKS, "", rows));
                }
            }
            _ => {}
        }
        self.refreshed_ms = 0;
        Ok(())
    }
}
