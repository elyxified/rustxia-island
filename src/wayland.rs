//! Wayland Layer-Shell runtime (`smithay-client-toolkit` + `calloop` + `wl_shm`)
//! with native Wayland Drag-and-Drop (`wl_data_device_manager`) for the Session File Shelf.

use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape as CursorShape, WpCursorShapeDeviceV1};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use log::{info, warn};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            channel::{self, Sender},
            timer::{TimeoutAction, Timer},
            EventLoop,
        },
        calloop_wayland_source::WaylandSource,
        client::{
            event_created_child,
            globals::registry_queue_init,
            protocol::{
                wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_keyboard,
                wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
            },
            Connection, Dispatch, Proxy, QueueHandle, WEnum,
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{cursor_shape::CursorShapeManager, PointerEvent, PointerEventKind, PointerHandler, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};

use crate::cava::CavaEngine;
use crate::config::{Config, IslandMode, MonitorMode, TabId};
use crate::interaction::{InteractionAction, InteractionState};
use crate::ipc::{self, IpcCommand, IpcResponse};
use crate::hypr_ipc::OverviewBackend;
use crate::island::{InteractiveId, IosActivitySnapshot, IosTab, IslandState};
use crate::lyrics::{LyricsProvider, LyricsProviderId};
use crate::media_assets::MediaAssets;
use crate::renderer::{render_island, Canvas};
use crate::shelf::FileShelf;
use crate::system::SystemBackend;
use crate::text::FontEngine;
use crate::theme::{self, Palette, ThemeState};
use crate::timer::FocusTimer;

/// Message returned from background D&D pipe reader back to the Wayland event loop.
enum DndDropMsg {
    Received {
        offer: wl_data_offer::WlDataOffer,
        mime: String,
        payload: String,
    },
}

struct DndState {
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    device: Option<wl_data_device::WlDataDevice>,
    /// Offered MIME types per `wl_data_offer` protocol ID.
    offer_mimes: HashMap<u32, Vec<String>>,
    /// Currently hovered incoming drag offer + accepted MIME + surface ID.
    active_offer: Option<(wl_data_offer::WlDataOffer, String, u32)>,
    /// Currently active outgoing drag source (when dragging a Shelf file OUT to another app).
    outgoing_source: Option<wl_data_source::WlDataSource>,
    outgoing_uri_list: Option<String>,
    outgoing_plain: Option<String>,
    drop_tx: Sender<DndDropMsg>,
}

struct MonitorSurface {
    output: wl_output::WlOutput,
    output_name: String,
    configured: bool,
    width: u32,
    height: u32,
    scale: i32,
    frame_pending: bool,
    needs_redraw: bool,
    last_input_region: Option<(i32, i32, i32, i32)>,
    prev_dirty_1: Option<(i32, i32, i32, i32)>,
    prev_dirty_2: Option<(i32, i32, i32, i32)>,
    force_full_clear: u8,
    committed_hidden: bool,
    unmapped_for_fullscreen: bool,
    requested_size: (u32, u32),
    last_drawn_lyric_key: Option<(u64, usize)>,

    island: IslandState,
    interaction: InteractionState,

    pool: Option<SlotPool>,
    layer: LayerSurface,
}

impl MonitorSurface {
    fn surface_id(&self) -> u32 {
        self.layer.wl_surface().id().protocol_id()
    }

    fn ensure_pool(&mut self, shm: &Shm) -> Result<()> {
        let phys_w = (self.width as usize * self.scale as usize).max(1);
        let phys_h = (self.height as usize * self.scale as usize).max(1);
        let frame_bytes = phys_w * phys_h * 4;

        let must_recreate = match &self.pool {
            None => true,
            Some(p) => p.len() > frame_bytes * 2 + 4096,
        };
        if must_recreate {
            self.pool =
                Some(SlotPool::new(frame_bytes * 2, shm).context("SlotPool::new failed")?);
            self.force_full_clear = 2;
        }
        Ok(())
    }

    fn update_input_region(&mut self, compositor: &CompositorState, cfg: &Config) {
        let next = self
            .island
            .input_region(self.width as f32, self.height as f32, cfg);
        if self.last_input_region == Some(next) {
            return;
        }
        if let Ok(region) = Region::new(compositor) {
            if next.2 > 0 && next.3 > 0 {
                region.add(next.0, next.1, next.2, next.3);
            }
            self.layer
                .wl_surface()
                .set_input_region(Some(region.wl_region()));
            self.last_input_region = Some(next);
        }
    }
}

pub struct AppState {
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    layer_shell: LayerShell,

    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    cursor_shape_manager: Option<CursorShapeManager>,
    cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    last_press_serial: u32,
    dnd: DndState,

    config: Config,
    theme: ThemeState,
    fonts: FontEngine,
    sys: SystemBackend,
    assets: MediaAssets,
    cava: CavaEngine,
    lyrics: LyricsProvider,
    shelf: FileShelf,
    timer: FocusTimer,
    ov: OverviewBackend,
    last_cap_gen: u64,
    started_at: Instant,
    surfaces: Vec<MonitorSurface>,
    last_active_output: Option<String>,
    gaming_frozen: bool,
    has_hypr_socket2: bool,
    should_quit: bool,
}

impl AppState {
    fn layer_namespace(&self) -> &'static str {
        if self.config.appearance.low_profile {
            // Distinct namespace bypasses Hyprland `^rustxia-island$` Kawase blur rules -> 0% GPU blur!
            "rustxia-island-eco"
        } else {
            "rustxia-island"
        }
    }

    /// Tight Wayland layer-surface sizing:
    /// Compact iOS pill uses ~780x80 instead of ~1228x600 (12x smaller texture & Hyprland blur FBO!).
    fn desired_surface_size_for(&self, is_open: bool, drag_over: bool, ios_tab: IosTab) -> (u32, u32) {
        if self.config.mode.style == IslandMode::DynamicIsland {
            let top_off = self.config.appearance.ios_top_offset.clamp(0.0, 48.0);
            if is_open || drag_over {
                let w = if !drag_over && ios_tab == IosTab::Overview {
                    1000
                } else if !drag_over && ios_tab == IosTab::Performance {
                    916
                } else {
                    812
                };
                (w, (440.0 + top_off).ceil() as u32)
            } else {
                // Fits 520px hovered 1-line lyrics pill + concave ears + 122px detached bubble comfortably
                (812, (76.0 + top_off).ceil() as u32)
            }
        } else {
            let (max_w, max_h) = IslandState::max_island_size(&self.config);
            let pad = (self.config.appearance.smoothing + self.config.appearance.rounding + 24.0).ceil();
            let w = if self.config.appearance.border_thickness > 0.5 {
                0
            } else {
                (max_w + pad * 2.0).ceil() as u32
            };
            let h = (max_h + self.config.appearance.border_thickness + pad + 16.0).ceil() as u32;
            (w, h)
        }
    }

    fn desired_surface_size(&self) -> (u32, u32) {
        self.desired_surface_size_for(false, false, IosTab::Media)
    }

    /// Dynamically grows/shrinks the Wayland LayerSurface so collapsed pills never keep a huge
    /// 1228x600 blur surface mapped over the upper half of the monitor!
    fn sync_surface_size(&mut self, idx: usize) -> bool {
        let Some(mon) = self.surfaces.get(idx) else {
            return false;
        };
        if !mon.configured || mon.unmapped_for_fullscreen {
            return false;
        }
        let want = self.desired_surface_size_for(mon.island.is_open, mon.island.drag_over_active, mon.island.ios_tab);
        let cur = mon.requested_size;
        if want == cur {
            return false;
        }
        let growing = want.0 > cur.0 || want.1 > cur.1;
        let shrinking = want.0 < cur.0 || want.1 < cur.1;
        // Never shrink surface height until collapse spring has completely settled!
        if shrinking && (mon.island.is_animating() || mon.island.ios_expand.value() > 0.02) {
            return false;
        }
        let anchor = if self.config.mode.style == IslandMode::Caelestia && self.config.appearance.border_thickness > 0.5 {
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT
        } else {
            Anchor::TOP
        };
        let mon = &mut self.surfaces[idx];
        mon.requested_size = want;
        if growing {
            // Surface resize can emit a transient compositor Leave/Enter; never collapse from it!
            mon.interaction.ios_leave_grace_at = None;
        } else if shrinking {
            // Immediately release oversized expanded SlotPool (e.g. 968x448 -> 780x84) & trim heap!
            mon.pool = None;
            crate::trim_heap();
        }
        mon.layer.set_anchor(anchor);
        mon.layer.set_size(want.0, want.1);
        mon.layer.commit();
        // Wait for compositor `configure` before attaching a buffer of the new dimensions
        // so Hyprland never stretches/squashes the previous frame's fonts during resize!
        true
    }

    /// Recreates Wayland layer surfaces when toggling Low-Profile (`rustxia-island` <-> `rustxia-island-eco`)
    /// so Hyprland Kawase blur immediately turns OFF in 0% GPU mode and back ON in normal mode!
    fn rebuild_layer_surfaces(&mut self, qh: &QueueHandle<Self>) {
        if self.gaming_frozen {
            return;
        }
        let ns = self.layer_namespace();
        let anchor = if self.config.mode.style == IslandMode::Caelestia && self.config.appearance.border_thickness > 0.5 {
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT
        } else {
            Anchor::TOP
        };
        let sizes: Vec<(u32, u32)> = self
            .surfaces
            .iter()
            .map(|m| self.desired_surface_size_for(m.island.is_open, m.island.drag_over_active, m.island.ios_tab))
            .collect();
        for (mon, (w, h)) in self.surfaces.iter_mut().zip(sizes) {
            let wl_surface = self.compositor_state.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                wl_surface,
                Layer::Overlay,
                Some(ns),
                Some(&mon.output),
            );
            layer.set_anchor(anchor);
            layer.set_size(w, h);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();

            // Old `mon.layer` drops here, cleanly destroying old wl_surface + zwlr_layer_surface_v1
            mon.layer = layer;
            mon.configured = false;
            mon.frame_pending = false;
            mon.needs_redraw = true;
            mon.requested_size = (w.max(1), h.max(1));
            mon.width = w.max(1);
            mon.height = h.max(1);
            mon.last_input_region = None;
            mon.prev_dirty_1 = None;
            mon.prev_dirty_2 = None;
            mon.force_full_clear = 2;
            mon.committed_hidden = false;
            mon.pool = None;
        }
        info!("Switched Wayland layer namespace -> '{}' (low_profile={})", ns, self.config.appearance.low_profile);
    }

    fn should_attach_to_output(&self, name: &str, existing_count: usize) -> bool {
        match self.config.monitor.mode {
            MonitorMode::All | MonitorMode::Focused => true,
            MonitorMode::Primary => existing_count == 0,
            MonitorMode::Connector => name.eq_ignore_ascii_case(&self.config.monitor.connector),
        }
    }

    fn spawn_surface_for_output(
        &mut self,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
        name: String,
    ) {
        if self.surfaces.iter().any(|s| s.output == output) {
            return;
        }
        if !self.should_attach_to_output(&name, self.surfaces.len()) {
            return;
        }

        let wl_surface = self.compositor_state.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Overlay,
            Some(self.layer_namespace()),
            Some(&output),
        );

        let anchor = if self.config.appearance.border_thickness > 0.5 {
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT
        } else {
            Anchor::TOP
        };
        let (w, h) = self.desired_surface_size();
        layer.set_anchor(anchor);
        layer.set_size(w, h);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();

        info!("Attached rustxia-island surface to output '{}'", name);

        self.surfaces.push(MonitorSurface {
            output,
            output_name: name,
            configured: false,
            width: w.max(1),
            height: h.max(1),
            scale: 1,
            frame_pending: false,
            needs_redraw: true,
            last_input_region: None,
            prev_dirty_1: None,
            prev_dirty_2: None,
            force_full_clear: 2,
            committed_hidden: false,
            unmapped_for_fullscreen: false,
            requested_size: (w.max(1), h.max(1)),
            last_drawn_lyric_key: None,
            island: IslandState::new(&self.config),
            interaction: InteractionState::default(),
            pool: None,
            layer,
        });
    }

    fn schedule_redraw(&mut self, idx: usize, qh: &QueueHandle<Self>) {
        if self.gaming_frozen {
            return;
        }
        let Some(mon) = self.surfaces.get_mut(idx) else {
            return;
        };
        mon.needs_redraw = true;
        if mon.configured && !mon.frame_pending {
            self.render_monitor(idx, qh);
        }
    }

    fn schedule_all_redraws(&mut self, qh: &QueueHandle<Self>) {
        for idx in 0..self.surfaces.len() {
            self.schedule_redraw(idx, qh);
        }
    }

    fn save_config_silent(&self) {
        if let Err(err) = self.config.save() {
            warn!("Failed to save config.toml: {err:#}");
        }
    }

    /// Hard Gaming Freeze: stops ALL processing, kills Cava, unmaps every Wayland layer surface
    /// (detaching null buffer per wlr-layer-shell spec), and drops SHM memory pools -> 0% CPU & 0% GPU!
    fn enter_fullscreen_freeze(&mut self) {
        if self.gaming_frozen {
            return;
        }
        self.gaming_frozen = true;
        self.cava.set_active(false);
        self.sys.active_osd = None;

        for mon in &mut self.surfaces {
            mon.island.is_open = false;
            mon.island.ripples.clear();
            mon.interaction.hovering_ios_pill = false;
            mon.interaction.hovering_ios_bubble = false;
            mon.interaction.hovering_wake_strip = false;
            mon.interaction.ios_leave_grace_at = None;
            mon.frame_pending = false;
            mon.needs_redraw = false;

            let wl_surf = mon.layer.wl_surface();
            if let Ok(region) = Region::new(&self.compositor_state) {
                wl_surf.set_input_region(Some(region.wl_region()));
            }
            wl_surf.attach(None, 0, 0);
            wl_surf.commit();

            mon.configured = false;
            mon.unmapped_for_fullscreen = true;
            mon.committed_hidden = true;
            mon.last_input_region = Some((0, 0, 0, 0));
            mon.prev_dirty_1 = None;
            mon.prev_dirty_2 = None;
            mon.force_full_clear = 2;
            mon.pool = None; // Return SHM buffer RAM while gaming
        }
        self.ov.set_capture_active(false);
        self.fonts.unload_idle_fonts(Instant::now() + Duration::from_secs(10));
        crate::trim_heap();
        info!("Fullscreen detected -> entered 0% CPU/GPU gaming freeze (surfaces unmapped)");
    }

    /// Seamlessly wakes from Gaming Freeze by re-mapping unmapped layer surfaces per wlr-layer-shell spec.
    fn exit_fullscreen_freeze(&mut self, qh: &QueueHandle<Self>) {
        if !self.gaming_frozen {
            return;
        }
        self.gaming_frozen = false;
        let now = Instant::now();
        let anchor = if self.config.appearance.border_thickness > 0.5 {
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT
        } else {
            Anchor::TOP
        };
        let mut to_redraw = Vec::new();
        for idx in 0..self.surfaces.len() {
            let (w, h) = self.desired_surface_size_for(self.surfaces[idx].island.is_open, self.surfaces[idx].island.drag_over_active, self.surfaces[idx].island.ios_tab);
            let mon = &mut self.surfaces[idx];
            mon.requested_size = (w.max(1), h.max(1));
            mon.island.last_awake_at = now;
            mon.committed_hidden = false;
            mon.force_full_clear = 2;
            mon.last_input_region = None;

            if mon.unmapped_for_fullscreen {
                mon.unmapped_for_fullscreen = false;
                mon.layer.set_anchor(anchor);
                mon.layer.set_size(w, h);
                mon.layer.set_exclusive_zone(-1);
                mon.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                // Bare commit without buffer requests compositor `configure` event to re-map cleanly
                mon.layer.commit();
            } else {
                to_redraw.push(idx);
            }
        }
        for idx in to_redraw {
            self.schedule_redraw(idx, qh);
        }
        info!("Exited fullscreen -> woke rustxia-island seamlessly");
    }

    fn apply_fullscreen_state(&mut self, is_fs: bool, qh: &QueueHandle<Self>) {
        self.sys.dash.fullscreen_active = is_fs;
        if is_fs && self.config.trigger.hide_in_fullscreen {
            self.enter_fullscreen_freeze();
        } else if self.gaming_frozen {
            self.exit_fullscreen_freeze(qh);
        }
    }


    fn render_monitor(&mut self, idx: usize, qh: &QueueHandle<Self>) {
        if self.gaming_frozen {
            return;
        }
        let now = Instant::now();
        let theme_anim = self.theme.update(now);

        let Some(mon) = self.surfaces.get_mut(idx) else {
            return;
        };
        if !mon.configured {
            return;
        }

        let is_ios = self.config.mode.style == IslandMode::DynamicIsland;
        let visible = mon.island.is_visible(&self.config);
        let active_tab = self
            .config
            .tabs
            .order
            .get(mon.island.active_tab)
            .copied()
            .unwrap_or(TabId::Dash);

        let low_prof = self.config.appearance.low_profile;
        let need_cava = !low_prof && if is_ios {
            mon.island.is_open && mon.island.ios_tab == IosTab::Media && self.sys.dash.media_playing
        } else {
            visible && !mon.island.settings_open && active_tab == TabId::Media
        };
        self.cava.set_active(need_cava);

        // Non-blocking background polling:
        // - In iOS mode: skip heavy `/proc` + `df` completely, throttle to 1200ms while hidden!
        if visible || is_ios {
            if is_ios {
                let need_hw = mon.island.is_open && mon.island.ios_tab == IosTab::Performance;
                let interval = if low_prof { 2200 } else if visible { 700 } else { 1250 };
                let _ = self.sys.poll_dash_if_due(need_hw, interval, low_prof);
                self.assets.update_art_url(&self.sys.dash.media_art_url);
                let want_lyrics = self.sys.dash.media_title != "Nothing Playing";
                if want_lyrics {
                    if self.lyrics.set_track(
                        &self.sys.dash.media_artist,
                        &self.sys.dash.media_title,
                        &self.sys.dash.media_album,
                        self.sys.dash.media_len_sec,
                    ) {
                        mon.island.lyrics_scroll_initialized = false;
                        mon.island.lyrics_wrap_cache = None;
                    }
                }
                if mon.island.is_open {
                    match mon.island.ios_tab {
                        IosTab::Tools => {
                            let _ = self.sys.poll_utils_if_due();
                        }
                        IosTab::Overview => {
                            self.ov.set_capture_active(true);
                            self.ov.refresh_if_due(false);
                        }
                        _ => {}
                    }
                }
            } else {
                match active_tab {
                    TabId::Dash | TabId::Media | TabId::Performance => {
                        let need_hw = matches!(active_tab, TabId::Dash | TabId::Performance);
                        if self.sys.poll_dash_if_due(need_hw, if low_prof { 2000 } else { 950 }, low_prof) {
                            mon.island.cpu_anim.set_target(
                                self.sys.dash.cpu_pct,
                                now,
                                self.config.appearance.anim_scale,
                            );
                            mon.island.mem_anim.set_target(
                                self.sys.dash.mem_pct,
                                now,
                                self.config.appearance.anim_scale,
                            );
                            mon.island.storage_anim.set_target(
                                self.sys.dash.storage_pct,
                                now,
                                self.config.appearance.anim_scale,
                            );
                        }
                        self.assets.update_art_url(&self.sys.dash.media_art_url);
                        if active_tab == TabId::Media {
                            if self.lyrics.set_track(
                                &self.sys.dash.media_artist,
                                &self.sys.dash.media_title,
                                &self.sys.dash.media_album,
                                self.sys.dash.media_len_sec,
                            ) {
                                mon.island.lyrics_scroll_initialized = false;
                                mon.island.lyrics_wrap_cache = None;
                            }
                        }
                    }
                    TabId::Utilities => {
                        self.sys.poll_utils_if_due();
                    }
                }
            }
        }

        if is_ios {
            // Smooth 220ms leave-grace collapse for expanded iOS hub
            if mon.island.is_open && !mon.island.drag_over_active && mon.island.dragging_overview_win.is_none() {
                if let Some(left_at) = mon.interaction.ios_leave_grace_at {
                    if now.saturating_duration_since(left_at) >= Duration::from_millis(220) {
                        mon.interaction.ios_leave_grace_at = None;
                        mon.island.set_open(false, now, &self.config);
                    }
                }
            }

            let has_media = self.sys.dash.media_title != "Nothing Playing";
            // Secondary detached metaball bubble splits off when media is primary AND a secondary activity runs
            let has_secondary = has_media
                && (!self.shelf.is_empty()
                    || self.timer.is_active()
                    || self.sys.utils.recording
                    || self.sys.utils.idle_inhibit);
            let act = IosActivitySnapshot {
                has_media,
                media_playing: self.sys.dash.media_playing,
                has_secondary,
                recording: self.sys.utils.recording,
                timer_active: self.timer.is_active(),
                timer_running: self.timer.running,
                shelf_non_empty: !self.shelf.is_empty(),
                idle_inhibit: self.sys.utils.idle_inhibit,
                has_osd: self.sys.active_osd_live().is_some(),
                fullscreen_active: self.sys.dash.fullscreen_active,
                pointer_engaged: mon.interaction.pointer_inside
                    && (mon.interaction.hovering_ios_pill || mon.interaction.hovering_ios_bubble || mon.island.is_open),
                hovering_pill: mon.interaction.hovering_ios_pill,
                hovering_bubble: mon.interaction.hovering_ios_bubble,
                hovering_wake: mon.interaction.hovering_wake_strip,
            };
            mon.island.sync_ios_targets(&self.config, act, now);
        }

        let _ = mon;
        if self.config.trigger.hide_in_fullscreen && self.sys.dash.fullscreen_active {
            self.enter_fullscreen_freeze();
            return;
        }
        if self.sync_surface_size(idx) {
            // Surface is growing to fit expanded hub; compositor will fire `configure` immediately
            return;
        }
        let mon = &mut self.surfaces[idx];
        mon.island.update(now, &self.config);
        mon.update_input_region(&self.compositor_state, &self.config);

        let now_visible = mon.island.is_visible(&self.config);
        let border_mode = !is_ios && self.config.appearance.border_thickness > 0.5;
        if !now_visible && !border_mode && !mon.island.is_animating() && mon.committed_hidden {
            mon.needs_redraw = false;
            mon.frame_pending = false;
            return;
        }

        let scale = mon.scale.max(1);
        let phys_w = (mon.width as i32 * scale).max(1);
        let phys_h = (mon.height as i32 * scale).max(1);
        let stride = phys_w * 4;
        let logical_w = mon.width as f32;
        let logical_h = mon.height as f32;

        if let Err(err) = mon.ensure_pool(&self.shm) {
            warn!("SHM pool init failed on {}: {err:#}", mon.output_name);
            return;
        }
        let pool = mon.pool.as_mut().unwrap();

        let (buffer, raw_bytes) =
            match pool.create_buffer(phys_w, phys_h, stride, wl_shm::Format::Argb8888) {
                Ok(pair) => pair,
                Err(err) => {
                    warn!("SHM create_buffer failed on {}: {err:?}", mon.output_name);
                    return;
                }
            };

        // Force full clear across all SlotPool buffers while animating so shrinking panels
        // never leave ghost trails; keep fast tight dirty-rect clearing once settled!
        if mon.island.is_animating() {
            mon.force_full_clear = 3;
        }
        let clear_rect = if mon.force_full_clear > 0 {
            mon.force_full_clear -= 1;
            None
        } else {
            union_rect(mon.prev_dirty_1, mon.prev_dirty_2)
                .map(|(x0, y0, x1, y1)| ((x0 - 8).max(0), (y0 - 8).max(0), (x1 + 8).min(phys_w), (y1 + 8).min(phys_h)))
        };

        let mut canvas = Canvas::new(raw_bytes, phys_w, phys_h, scale, self.config.round_scale());
        let elapsed_sec = self.started_at.elapsed().as_secs_f32();
        let curr_dirty = render_island(
            &mut canvas,
            logical_w,
            logical_h,
            clear_rect,
            &mut mon.island,
            self.theme.palette(),
            &self.config,
            &mut self.fonts,
            &self.sys,
            &self.assets,
            &mut self.cava,
            &self.lyrics,
            &self.shelf,
            &self.timer,
            &self.ov,
            now,
            elapsed_sec,
        );

        let damage = if clear_rect.is_none() {
            Some((0, 0, phys_w, phys_h))
        } else {
            union_rect(clear_rect, curr_dirty)
        };
        mon.prev_dirty_2 = mon.prev_dirty_1;
        mon.prev_dirty_1 = curr_dirty;
        mon.committed_hidden = curr_dirty.is_none() && !mon.island.is_animating();

        let wl_surf = mon.layer.wl_surface();
        wl_surf.set_buffer_scale(scale);
        if let Err(err) = buffer.attach_to(wl_surf) {
            warn!("SHM attach_to failed: {err:?}");
            return;
        }
        if let Some((dx0, dy0, dx1, dy1)) = damage {
            let dw = (dx1 - dx0).max(1);
            let dh = (dy1 - dy0).max(1);
            wl_surf.damage_buffer(dx0, dy0, dw, dh);
        }

        let pos_ms = (self.sys.dash.live_media_pos_sec() * 1000.0).round() as i64;
        mon.last_drawn_lyric_key = Some(
            self.lyrics
                .active_line_key(pos_ms, self.sys.dash.live_media_progress()),
        );

        let grace_pending = is_ios && mon.island.is_open && mon.interaction.ios_leave_grace_at.is_some();
        // Only chain native-refresh `wl_surface::frame()` during short spring/theme morphs!
        // Steady-state lyrics & compact EQ are paced cleanly at ~30 FPS (or line-change-only in Low-Profile)
        // by the adaptive timer so 120/144/165Hz displays never hammer integrated GPUs!
        let keep_native_fps = mon.island.is_animating()
            || theme_anim
            || self.theme.is_animating()
            || grace_pending;
        mon.needs_redraw = false;

        if keep_native_fps {
            wl_surf.frame(qh, wl_surf.clone());
            mon.frame_pending = true;
        } else {
            mon.frame_pending = false;
        }

        wl_surf.commit();
    }

    /// Initiates a native Wayland Drag-and-Drop operation dragging a held Shelf item OUT to another app!
    fn start_shelf_drag_out(&mut self, idx: usize, item_idx: usize, qh: &QueueHandle<Self>) {
        let Some(item) = self.shelf.items.get(item_idx) else {
            return;
        };
        let (Some(mgr), Some(dev)) = (&self.dnd.manager, &self.dnd.device) else {
            // Fallback to clipboard copy if compositor has no data device
            self.shelf.copy_item_to_clipboard(item_idx);
            return;
        };

        if let Some(old_src) = self.dnd.outgoing_source.take() {
            old_src.destroy();
        }

        let uri_list = format!("{}\r\n", item.file_uri());
        let plain = item.path.display().to_string();
        let source = mgr.create_data_source(qh, ());
        source.offer("text/uri-list".into());
        source.offer("text/plain;charset=utf-8".into());
        source.offer("text/plain".into());
        source.set_actions(wl_data_device_manager::DndAction::Copy);

        let origin = self.surfaces[idx].layer.wl_surface();
        dev.start_drag(Some(&source), origin, None, self.last_press_serial);

        self.dnd.outgoing_source = Some(source);
        self.dnd.outgoing_uri_list = Some(uri_list);
        self.dnd.outgoing_plain = Some(plain);
        self.shelf.status_hint = Some(format!("Dragging {}…", item.display_name));
    }

    fn begin_perf_win_edit(&mut self, idx: usize) {
        for (i, s) in self.surfaces.iter_mut().enumerate() {
            if i == idx {
                s.island.perf_win_editing = true;
                s.island.perf_win_buf = self.config.appearance.perf_graph_secs.to_string();
                s.island.perf_win_select_all = true;
                s.layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
                s.layer.commit();
            } else if s.island.perf_win_editing {
                s.island.perf_win_editing = false;
                s.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                s.layer.commit();
            }
        }
    }

    fn finish_perf_win_edit(&mut self, commit_val: bool) -> bool {
        let mut changed = false;
        let mut parsed_secs: Option<u16> = None;
        for s in &mut self.surfaces {
            if s.island.perf_win_editing {
                if commit_val {
                    if let Ok(v) = s.island.perf_win_buf.trim().parse::<u16>() {
                        parsed_secs = Some(v.clamp(5, 600));
                    }
                }
                s.island.perf_win_editing = false;
                s.island.perf_win_select_all = false;
                s.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                s.layer.commit();
                changed = true;
            }
        }
        if let Some(secs) = parsed_secs {
            if self.config.appearance.perf_graph_secs != secs {
                self.config.appearance.perf_graph_secs = secs;
                self.save_config_silent();
            }
        }
        changed
    }

    fn step_perf_win_secs(&mut self, delta: i32) {
        self.finish_perf_win_edit(true);
        let cur = self.config.appearance.perf_graph_secs as i32;
        let next = (cur + delta).clamp(10, 600) as u16;
        self.config.appearance.perf_graph_secs = next;
        self.save_config_silent();
    }

    fn execute_interactive_action(
        &mut self,
        idx: usize,
        id: InteractiveId,
        x: f32,
        now: Instant,
        qh: &QueueHandle<Self>,
    ) {
        match id {
            InteractiveId::Tab(tab_i) => {
                self.surfaces[idx].island.set_tab(tab_i, now, &self.config);
            }
            InteractiveId::ToggleSettings => {
                self.surfaces[idx].island.toggle_settings(now, &self.config);
            }
            InteractiveId::IosSwitchTab(tab) => {
                self.surfaces[idx].island.dragging_overview_win = None;
                self.surfaces[idx].island.set_ios_tab(tab, now, &self.config);
                if tab == IosTab::Overview {
                    self.ov.refresh_if_due(true);
                }
            }
            InteractiveId::IosExpandHub => {
                // Choose the smartest default tab based on what's active on the pill!
                let target_tab = if self.sys.dash.media_title != "Nothing Playing" {
                    IosTab::Media
                } else if self.sys.utils.recording || self.timer.is_active() {
                    IosTab::Tools
                } else if !self.shelf.is_empty() {
                    IosTab::Shelf
                } else {
                    self.surfaces[idx].island.ios_tab
                };
                self.surfaces[idx].island.set_ios_tab(target_tab, now, &self.config);
                self.surfaces[idx].island.set_open(true, now, &self.config);
            }
            InteractiveId::IosBubbleClick => {
                let target_tab = if !self.shelf.is_empty() && !self.timer.is_active() && !self.sys.utils.recording {
                    IosTab::Shelf
                } else {
                    IosTab::Tools
                };
                self.surfaces[idx].island.set_ios_tab(target_tab, now, &self.config);
                self.surfaces[idx].island.set_open(true, now, &self.config);
            }
            InteractiveId::SwitchMode(mode) => {
                if self.config.mode.style != mode {
                    self.config.mode.style = mode;
                    self.save_config_silent();
                    for s in &mut self.surfaces {
                        s.island.ripples.clear();
                        s.island.settings_open = false;
                        s.island.is_open = true;
                        s.island.sync_config(&self.config, now);
                        s.last_input_region = None;
                    }
                    for idx in 0..self.surfaces.len() { self.sync_surface_size(idx); }
                    self.schedule_all_redraws(qh);
                }
            }
            InteractiveId::SliderOpacity => {
                if let Some(target) = self.surfaces[idx]
                    .island
                    .hit_targets
                    .iter()
                    .find(|t| t.id == id)
                {
                    let pct = ((x - target.rect.x) / target.rect.w.max(1.0)).clamp(0.0, 1.0);
                    self.config.appearance.opacity = (0.25 + pct * 0.75).clamp(0.25, 1.0);
                    self.save_config_silent();
                }
            }
            InteractiveId::OpacityPreset(pct) => {
                self.config.appearance.opacity = (pct as f32 / 100.0).clamp(0.25, 1.0);
                self.save_config_silent();
            }
            InteractiveId::SliderRounding => {
                if let Some(target) = self.surfaces[idx]
                    .island
                    .hit_targets
                    .iter()
                    .find(|t| t.id == id)
                {
                    let pct = ((x - target.rect.x) / target.rect.w.max(1.0)).clamp(0.0, 1.0);
                    let raw = (pct * 36.0).round();
                    self.config.appearance.rounding = if raw <= 1.0 { 0.0 } else { raw.clamp(0.0, 36.0) };
                    self.save_config_silent();
                }
            }
            InteractiveId::SliderTopOffset => {
                if let Some(target) = self.surfaces[idx]
                    .island
                    .hit_targets
                    .iter()
                    .find(|t| t.id == id)
                {
                    let pct = ((x - target.rect.x) / target.rect.w.max(1.0)).clamp(0.0, 1.0);
                    let raw_off = (pct * 40.0).round(); self.config.appearance.ios_top_offset = if raw_off <= 1.0 { 0.0 } else { raw_off.clamp(0.0, 40.0) };
                    for s in &mut self.surfaces {
                        s.last_input_region = None;
                    }
                    self.save_config_silent();
                }
            }
            InteractiveId::ToggleTranslucentCards => {
                self.config.appearance.translucent_cards = !self.config.appearance.translucent_cards;
                self.save_config_silent();
            }
            InteractiveId::ToggleHoverOpen => {
                self.config.trigger.show_on_hover = !self.config.trigger.show_on_hover;
                self.save_config_silent();
                for s in &mut self.surfaces {
                    s.last_input_region = None;
                }
            }
            InteractiveId::SetPerfLayout(layout) => {
                self.config.appearance.perf_layout = layout;
                self.save_config_silent();
            }
            InteractiveId::SetPerfWindow(secs) => {
                self.finish_perf_win_edit(false);
                self.config.appearance.perf_graph_secs = secs.clamp(5, 600);
                self.save_config_silent();
            }
            InteractiveId::PerfWindowDec => {
                self.step_perf_win_secs(-10);
            }
            InteractiveId::PerfWindowInc => {
                self.step_perf_win_secs(10);
            }
            InteractiveId::PerfWindowInput => {
                self.begin_perf_win_edit(idx);
            }
            InteractiveId::ToggleBgShapes => {
                self.config.appearance.bg_shapes = !self.config.appearance.bg_shapes;
                self.save_config_silent();
            }
            InteractiveId::ToggleOverviewFollow => {
                self.config.trigger.overview_follow_moved = !self.config.trigger.overview_follow_moved;
                self.save_config_silent();
            }
            InteractiveId::ToggleSmartAutoHide => {
                self.config.trigger.smart_auto_hide = !self.config.trigger.smart_auto_hide;
                self.save_config_silent();
                for s in &mut self.surfaces {
                    s.island.last_awake_at = now;
                    s.last_input_region = None;
                }
                self.schedule_all_redraws(qh);
            }
            InteractiveId::ToggleHideInFullscreen => {
                self.config.trigger.hide_in_fullscreen = !self.config.trigger.hide_in_fullscreen;
                self.save_config_silent();
                if !self.config.trigger.hide_in_fullscreen && self.gaming_frozen {
                    self.exit_fullscreen_freeze(qh);
                } else {
                    self.schedule_all_redraws(qh);
                }
            }
            InteractiveId::ToggleLowProfile => {
                self.config.appearance.low_profile = !self.config.appearance.low_profile;
                if self.config.appearance.low_profile {
                    self.cava.set_active(false);
                    for s in &mut self.surfaces {
                        s.island.ripples.clear();
                    }
                }
                self.save_config_silent();
                self.rebuild_layer_surfaces(qh);
            }
            InteractiveId::CycleLyricsProvider => {
                let cur = LyricsProviderId::from_str_loose(&self.config.media.lyrics_provider);
                let next = cur.next();
                self.config.media.lyrics_provider = next.config_key().to_string();
                self.save_config_silent();
                self.lyrics.set_preferred_provider(next);
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                for s in &mut self.surfaces {
                    s.island.lyrics_scroll_initialized = false;
                    s.island.lyrics_wrap_cache = None;
                }
                self.schedule_all_redraws(qh);
            }
            InteractiveId::ToggleIgnoreBrowsers => {
                self.config.media.ignore_browsers = !self.config.media.ignore_browsers;
                self.save_config_silent();
                self.sys.set_media_prefs(
                    self.config.media.preferred_player.clone(),
                    self.config.media.ignore_browsers,
                );
                self.assets.update_art_url(&self.sys.dash.media_art_url);
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                self.schedule_all_redraws(qh);
            }
            InteractiveId::CycleMprisSource => {
                let next = self.sys.cycle_mpris_source();
                self.config.media.preferred_player = next;
                self.save_config_silent();
                self.assets.update_art_url(&self.sys.dash.media_art_url);
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                self.schedule_all_redraws(qh);
            }
            InteractiveId::Toggle12hClock => {
                self.config.appearance.twelve_hour_clock = !self.config.appearance.twelve_hour_clock;
                self.save_config_silent();
            }
            InteractiveId::ToggleClockSeconds => {
                self.config.appearance.show_clock_seconds = !self.config.appearance.show_clock_seconds;
                self.save_config_silent();
            }
            InteractiveId::SyncNoctaliaNow => {
                let _ = theme::install_noctalia_template();
                let (palette, _) = Palette::load_auto(&self.config.resolved_palette_path());
                self.theme.transition_to(palette, now);
                self.schedule_all_redraws(qh);
            }
            InteractiveId::CalPrevMonth => self.sys.step_calendar_month(-1),
            InteractiveId::CalNextMonth => self.sys.step_calendar_month(1),
            InteractiveId::CalToday => self.sys.reset_calendar_today(),
            InteractiveId::MediaPrev => self.sys.media_cmd("previous"),
            InteractiveId::MediaPlayPause => self.sys.media_cmd("play-pause"),
            InteractiveId::MediaNext => self.sys.media_cmd("next"),
            InteractiveId::ToggleWifi => self.sys.toggle_wifi(),
            InteractiveId::ToggleBluetooth => self.sys.toggle_bluetooth(),
            InteractiveId::ToggleMic => self.sys.toggle_mic(),
            InteractiveId::ToggleGameMode => self.sys.toggle_game_mode(),
            InteractiveId::ToggleDnd => self.sys.toggle_dnd(),
            InteractiveId::ToggleIdleInhibit => self.sys.toggle_idle_inhibit(),
            InteractiveId::ToggleRecord => {
                if self.sys.toggle_recording() {
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx].island.set_open(false, now, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(false, geom, &self.config);
                }
            }
            InteractiveId::ToggleRecordRegion => {
                self.sys.utils.record_region = !self.sys.utils.record_region;
            }
            InteractiveId::ToggleRecordAudio => {
                self.sys.utils.record_audio = !self.sys.utils.record_audio;
            }
            InteractiveId::ToolScreenshot => {
                self.surfaces[idx].island.set_open(false, now, &self.config);
                self.sys.screenshot_region();
            }
            InteractiveId::ToolColorPicker => {
                self.surfaces[idx].island.set_open(false, now, &self.config);
                self.sys.pick_color();
            }
            InteractiveId::TimerPreset(mins) => {
                self.timer.set_minutes(mins, false);
            }
            InteractiveId::TimerToggle => {
                self.timer.toggle();
            }
            InteractiveId::TimerReset => {
                self.timer.reset();
            }
            InteractiveId::ShelfItem(item_i) => {
                // Single click opens/copies; dragging > 8px triggers native Wayland drag-out
                self.shelf.open_item(item_i);
            }
            InteractiveId::ShelfCopyItem(item_i) => {
                self.shelf.copy_item_to_clipboard(item_i);
            }
            InteractiveId::ShelfRemoveItem(item_i) => {
                self.shelf.remove(item_i);
            }
            InteractiveId::ShelfPasteClipboard => {
                self.shelf.paste_from_clipboard();
            }
            InteractiveId::ShelfCopyAll => {
                self.shelf.copy_all_to_clipboard();
            }
            InteractiveId::ShelfClear => {
                self.shelf.clear();
            }
            InteractiveId::SliderVolume
            | InteractiveId::SliderBrightness
            | InteractiveId::SliderMediaSeek => {
                if let Some(target) = self.surfaces[idx]
                    .island
                    .hit_targets
                    .iter()
                    .find(|t| t.id == id)
                {
                    let pct = ((x - target.rect.x) / target.rect.w.max(1.0)).clamp(0.0, 1.0);
                    match id {
                        InteractiveId::SliderVolume => self.sys.set_volume(pct),
                        InteractiveId::SliderBrightness => self.sys.set_brightness(pct),
                        InteractiveId::SliderMediaSeek => self.sys.seek_media(pct),
                        _ => {}
                    }
                }
            }
            InteractiveId::LyricSeekMs(ms) => {
                if self.sys.dash.media_len_sec > 0.0 {
                    let frac = ((ms as f64 / 1000.0) / self.sys.dash.media_len_sec) as f32;
                    self.sys.seek_media(frac);
                }
            }
            InteractiveId::OverviewFocusWs(ws_id) => {
                if let Some((_, addr, _, _, _, true)) = self.surfaces[idx].island.dragging_overview_win.take() {
                    self.ov.move_window_to_workspace(addr, ws_id, self.config.trigger.overview_follow_moved);
                } else {
                    self.surfaces[idx].island.dragging_overview_win = None;
                    self.ov.switch_workspace(ws_id);
                    self.surfaces[idx].island.set_open(false, now, &self.config);
                }
            }
            InteractiveId::OverviewWinItem(win_i) => {
                let snap = self.ov.snapshot();
                if let Some(w) = snap.windows.get(win_i) {
                    let pos = self.surfaces[idx].interaction.drag_start;
                    self.surfaces[idx].island.dragging_overview_win =
                        Some((win_i, w.address.clone(), w.class.clone(), pos, pos, false));
                }
            }
            InteractiveId::OverviewCloseWin(win_i) => {
                let snap = self.ov.snapshot();
                if let Some(w) = snap.windows.get(win_i) {
                    self.ov.close_window(w.address.clone());
                }
            }
        }
    }

    fn resolve_target_monitor_index(&self) -> Option<usize> {
        if self.surfaces.is_empty() {
            return None;
        }
        if self.config.monitor.mode == MonitorMode::Focused {
            if let Some(focused) = query_focused_monitor() {
                if let Some(i) = self
                    .surfaces
                    .iter()
                    .position(|s| s.output_name.eq_ignore_ascii_case(&focused))
                {
                    return Some(i);
                }
            }
            if let Some(last) = &self.last_active_output {
                if let Some(i) = self.surfaces.iter().position(|s| &s.output_name == last) {
                    return Some(i);
                }
            }
        }
        if let Some(i) = self
            .surfaces
            .iter()
            .position(|s| s.island.is_open || s.interaction.pointer_inside)
        {
            return Some(i);
        }
        Some(0)
    }

    fn handle_ipc(&mut self, cmd: IpcCommand, qh: &QueueHandle<Self>) -> IpcResponse {
        let now = Instant::now();
        match cmd {
            IpcCommand::Toggle => {
                if let Some(idx) = self.resolve_target_monitor_index() {
                    let next_open = !self.surfaces[idx].island.is_open;
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx].island.set_open(next_open, now, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(next_open, geom, &self.config);
                    self.schedule_redraw(idx, qh);
                    IpcResponse {
                        ok: true,
                        message: if next_open { "opened" } else { "closed" }.into(),
                    }
                } else {
                    IpcResponse {
                        ok: false,
                        message: "no active outputs".into(),
                    }
                }
            }
            IpcCommand::Open { tab } => {
                if let Some(idx) = self.resolve_target_monitor_index() {
                    if let Some(tab_name) = tab {
                        if self.config.mode.style == IslandMode::DynamicIsland {
                            let low = tab_name.to_ascii_lowercase();
                            let ios_tab = match low.as_str() {
                                "shelf" | "files" => Some(IosTab::Shelf),
                                "tools" | "timer" | "utilities" => Some(IosTab::Tools),
                                "settings" => Some(IosTab::Settings),
                                "media" | "lyrics" => Some(IosTab::Media),
                                "overview" | "ws" | "workspaces" => Some(IosTab::Overview),
                                "performance" | "perf" => Some(IosTab::Performance),
                                _ => None,
                            };
                            if matches!(low.as_str(), "overview" | "ws" | "workspaces") {
                                self.ov.refresh_if_due(true);
                            }
                            if let Some(t) = ios_tab {
                                self.surfaces[idx].island.set_ios_tab(t, now, &self.config);
                            }
                        } else if let Some(tab_id) = TabId::from_str_loose(&tab_name) {
                            if let Some(pos) =
                                self.config.tabs.order.iter().position(|&t| t == tab_id)
                            {
                                self.surfaces[idx].island.set_tab(pos, now, &self.config);
                            }
                        }
                    }
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx].island.set_open(true, now, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(true, geom, &self.config);
                    self.schedule_redraw(idx, qh);
                    IpcResponse {
                        ok: true,
                        message: "opened".into(),
                    }
                } else {
                    IpcResponse {
                        ok: false,
                        message: "no active outputs".into(),
                    }
                }
            }
            IpcCommand::Close => {
                for idx in 0..self.surfaces.len() {
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx].island.set_open(false, now, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(false, geom, &self.config);
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: "closed".into(),
                }
            }
            IpcCommand::Hide => {
                for idx in 0..self.surfaces.len() {
                    self.surfaces[idx].island.set_manual_hidden(true, now, &self.config);
                    self.surfaces[idx].last_input_region = None;
                    self.surfaces[idx].committed_hidden = false;
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: "hidden".into(),
                }
            }
            IpcCommand::Show => {
                for idx in 0..self.surfaces.len() {
                    self.surfaces[idx].island.set_manual_hidden(false, now, &self.config);
                    self.surfaces[idx].last_input_region = None;
                    self.surfaces[idx].committed_hidden = false;
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: "shown".into(),
                }
            }
            IpcCommand::ToggleHide => {
                let next_hidden = self
                    .surfaces
                    .first()
                    .map(|s| !s.island.manual_hidden)
                    .unwrap_or(false);
                for idx in 0..self.surfaces.len() {
                    self.surfaces[idx]
                        .island
                        .set_manual_hidden(next_hidden, now, &self.config);
                    self.surfaces[idx].last_input_region = None;
                    self.surfaces[idx].committed_hidden = false;
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: if next_hidden { "hidden" } else { "shown" }.into(),
                }
            }
            IpcCommand::Tab { target } => {
                if let Some(idx) = self.resolve_target_monitor_index() {
                    match target.to_ascii_lowercase().as_str() {
                        "next" => self.surfaces[idx].island.step_tab(1, now, &self.config),
                        "prev" | "previous" => {
                            self.surfaces[idx].island.step_tab(-1, now, &self.config)
                        }
                        other => {
                            if let Some(tab_id) = TabId::from_str_loose(other) {
                                if let Some(pos) =
                                    self.config.tabs.order.iter().position(|&t| t == tab_id)
                                {
                                    self.surfaces[idx].island.set_tab(pos, now, &self.config);
                                }
                            } else {
                                return IpcResponse {
                                    ok: false,
                                    message: format!("unknown tab '{}'", other),
                                };
                            }
                        }
                    }
                    self.schedule_redraw(idx, qh);
                    IpcResponse {
                        ok: true,
                        message: "switched tab".into(),
                    }
                } else {
                    IpcResponse {
                        ok: false,
                        message: "no active outputs".into(),
                    }
                }
            }
            IpcCommand::Mode { style } => {
                let next_mode = if style.eq_ignore_ascii_case("toggle") {
                    match self.config.mode.style {
                        IslandMode::DynamicIsland => IslandMode::Caelestia,
                        IslandMode::Caelestia => IslandMode::DynamicIsland,
                    }
                } else if let Some(m) = IslandMode::from_str_loose(&style) {
                    m
                } else {
                    return IpcResponse {
                        ok: false,
                        message: format!("unknown mode '{}' (use ios | caelestia | toggle)", style),
                    };
                };
                self.config.mode.style = next_mode;
                self.save_config_silent();
                for s in &mut self.surfaces {
                    s.island.sync_config(&self.config, now);
                    s.last_input_region = None;
                }
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("mode: {}", next_mode.label()),
                }
            }
            IpcCommand::Settings => {
                if let Some(idx) = self.resolve_target_monitor_index() {
                    self.surfaces[idx].island.toggle_settings(now, &self.config);
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(true, geom, &self.config);
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: "toggled settings".into(),
                }
            }
            IpcCommand::ToggleTab { tab } => {
                let low = tab.to_ascii_lowercase();
                if let Some(idx) = self.resolve_target_monitor_index() {
                    if self.config.mode.style == IslandMode::DynamicIsland {
                        let target = match low.as_str() {
                            "media" | "lyrics" => IosTab::Media,
                            "overview" | "ws" | "workspaces" => IosTab::Overview,
                            "performance" | "perf" => IosTab::Performance,
                            "shelf" | "files" => IosTab::Shelf,
                            "tools" | "timer" | "utilities" | "utils" => IosTab::Tools,
                            "settings" => IosTab::Settings,
                            "dash" | "dashboard" => IosTab::Media,
                            _ => IosTab::Media,
                        };
                        let closing = self.surfaces[idx].island.is_open
                            && self.surfaces[idx].island.ios_tab == target;
                        if closing {
                            self.surfaces[idx].island.set_open(false, now, &self.config);
                        } else {
                            if target == IosTab::Overview {
                                self.ov.refresh_if_due(true);
                            }
                            self.surfaces[idx].island.set_ios_tab(target, now, &self.config);
                            self.surfaces[idx].island.set_open(true, now, &self.config);
                        }
                    } else {
                        let wanted = match low.as_str() {
                            "dash" | "dashboard" | "overview" | "ws" => Some(TabId::Dash),
                            "media" | "lyrics" => Some(TabId::Media),
                            "performance" | "perf" => Some(TabId::Performance),
                            "utilities" | "utils" | "tools" | "shelf" => Some(TabId::Utilities),
                            _ => None,
                        };
                        if let Some(tid) = wanted {
                            if let Some(pos) = self.config.tabs.order.iter().position(|t| *t == tid) {
                                let closing = self.surfaces[idx].island.is_open
                                    && !self.surfaces[idx].island.settings_open
                                    && self.surfaces[idx].island.active_tab == pos;
                                if closing {
                                    self.surfaces[idx].island.set_open(false, now, &self.config);
                                } else {
                                    self.surfaces[idx].island.set_tab(pos, now, &self.config);
                                    self.surfaces[idx].island.set_open(true, now, &self.config);
                                }
                            }
                        }
                    }
                    let is_open = self.surfaces[idx].island.is_open;
                    let geom = self.surfaces[idx]
                        .island
                        .panel_geometry(self.surfaces[idx].width as f32, &self.config);
                    self.surfaces[idx]
                        .interaction
                        .on_external_open_changed(is_open, geom, &self.config);
                    self.schedule_redraw(idx, qh);
                }
                IpcResponse {
                    ok: true,
                    message: format!("toggled tab: {low}"),
                }
            }
            IpcCommand::Opacity { percent } => {
                self.config.appearance.opacity = (percent as f32 / 100.0).clamp(0.25, 1.0);
                self.save_config_silent();
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("opacity: {}%", (self.config.appearance.opacity * 100.0).round() as u8),
                }
            }
            IpcCommand::LowProfile { mode } => {
                let next = match mode.to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" => true,
                    "off" | "false" | "0" => false,
                    _ => !self.config.appearance.low_profile,
                };
                let changed = self.config.appearance.low_profile != next;
                self.config.appearance.low_profile = next;
                if next {
                    self.cava.set_active(false);
                }
                self.save_config_silent();
                if changed {
                    self.rebuild_layer_surfaces(qh);
                } else {
                    self.schedule_all_redraws(qh);
                }
                IpcResponse {
                    ok: true,
                    message: format!("low_profile: {}", if next { "on (0% GPU eco, blur disabled)" } else { "off" }),
                }
            }
            IpcCommand::TopOffset { pixels } => {
                self.config.appearance.ios_top_offset = (pixels as f32).clamp(0.0, 48.0);
                self.save_config_silent();
                for s in &mut self.surfaces {
                    s.last_input_region = None;
                }
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("ios_top_offset: {}px", self.config.appearance.ios_top_offset.round() as u8),
                }
            }
            IpcCommand::ShelfAdd { paths } => {
                let mut added = 0;
                for p in paths {
                    if self.shelf.add_path(PathBuf::from(p)) {
                        added += 1;
                    }
                }
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("added {added} item(s); shelf now holds {}", self.shelf.len()),
                }
            }
            IpcCommand::ShelfClear => {
                self.shelf.clear();
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: "shelf cleared".into(),
                }
            }
            IpcCommand::ShelfList => {
                let names: Vec<String> = self
                    .shelf
                    .items
                    .iter()
                    .map(|i| i.path.display().to_string())
                    .collect();
                IpcResponse {
                    ok: true,
                    message: if names.is_empty() {
                        "shelf empty".into()
                    } else {
                        names.join("\n")
                    },
                }
            }
            IpcCommand::Timer { action } => {
                match action.to_ascii_lowercase().as_str() {
                    "toggle" | "start" | "pause" => self.timer.toggle(),
                    "reset" | "stop" => self.timer.reset(),
                    other => {
                        if let Ok(mins) = other.trim_end_matches('m').parse::<u64>() {
                            self.timer.set_minutes(mins, true);
                        } else {
                            return IpcResponse {
                                ok: false,
                                message: format!("invalid timer action '{other}' (e.g. 25m, toggle, reset)"),
                            };
                        }
                    }
                }
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("timer: {} (running={})", self.timer.formatted(), self.timer.running),
                }
            }
            IpcCommand::PlayerList => {
                let players = crate::system::list_mpris_players();
                let mut lines = vec![format!(
                    "preferred={}, active={}, ignore_browsers={}",
                    self.config.media.preferred_player,
                    if self.sys.dash.active_mpris_player.is_empty() {
                        "none"
                    } else {
                        &self.sys.dash.active_mpris_player
                    },
                    self.config.media.ignore_browsers
                )];
                for p in players {
                    lines.push(format!("  - {} ({})", p, crate::system::friendly_player_name(&p)));
                }
                IpcResponse {
                    ok: true,
                    message: lines.join("\n"),
                }
            }
            IpcCommand::PlayerSet { target } => {
                let selected = if target.eq_ignore_ascii_case("next") {
                    self.sys.cycle_mpris_source()
                } else {
                    self.sys
                        .set_media_prefs(target.clone(), self.config.media.ignore_browsers);
                    target
                };
                self.config.media.preferred_player = selected.clone();
                self.save_config_silent();
                self.assets.update_art_url(&self.sys.dash.media_art_url);
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("mpris source: {}", self.sys.dash.mpris_badge_label(&selected)),
                }
            }
            IpcCommand::IgnoreBrowsers { enabled } => {
                self.config.media.ignore_browsers = enabled;
                self.save_config_silent();
                self.sys
                    .set_media_prefs(self.config.media.preferred_player.clone(), enabled);
                self.assets.update_art_url(&self.sys.dash.media_art_url);
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("ignore_browsers: {enabled}"),
                }
            }
            IpcCommand::LyricsSource { provider } => {
                let pid = LyricsProviderId::from_str_loose(&provider);
                self.config.media.lyrics_provider = provider.to_ascii_lowercase();
                self.save_config_silent();
                self.lyrics.set_preferred_provider(pid);
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                for s in &mut self.surfaces {
                    s.island.lyrics_scroll_initialized = false;
                    s.island.lyrics_wrap_cache = None;
                }
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: format!("lyrics provider: {}", pid.label()),
                }
            }
            IpcCommand::LyricsClearCache => {
                self.lyrics.clear_cache();
                self.lyrics.set_track(
                    &self.sys.dash.media_artist,
                    &self.sys.dash.media_title,
                    &self.sys.dash.media_album,
                    self.sys.dash.media_len_sec,
                );
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: "lyrics cache cleared".into(),
                }
            }
            IpcCommand::ReloadTheme => {
                let (palette, _) = Palette::load_auto(&self.config.resolved_palette_path());
                self.theme.transition_to(palette, now);
                self.schedule_all_redraws(qh);
                IpcResponse {
                    ok: true,
                    message: "theme reloaded".into(),
                }
            }
            IpcCommand::ReloadConfig => match Config::load_or_create() {
                Ok(new_cfg) => {
                    self.config = new_cfg;
                    self.sys.set_media_prefs(self.config.media.preferred_player.clone(), self.config.media.ignore_browsers);
                    let (palette, _) = Palette::load_auto(&self.config.resolved_palette_path());
                    self.theme.transition_to(palette, now);
                    for idx in 0..self.surfaces.len() {
                        self.surfaces[idx].island.sync_config(&self.config, now);
                        self.surfaces[idx].last_input_region = None;
                        self.schedule_redraw(idx, qh);
                    }
                    IpcResponse {
                        ok: true,
                        message: "config reloaded".into(),
                    }
                }
                Err(e) => IpcResponse {
                    ok: false,
                    message: format!("config reload failed: {e:#}"),
                },
            },
            IpcCommand::Status => {
                let open_count = self.surfaces.iter().filter(|s| s.island.is_open).count();
                IpcResponse {
                    ok: true,
                    message: format!(
                        "mode={}, opacity={}%, monitors={}, open={}, shelf={}, timer={}",
                        self.config.mode.style.label(),
                        (self.config.appearance.opacity * 100.0).round() as u8,
                        self.surfaces.len(),
                        open_count,
                        self.shelf.len(),
                        self.timer.formatted()
                    ),
                }
            }
            IpcCommand::Quit => {
                self.should_quit = true;
                IpcResponse {
                    ok: true,
                    message: "shutting down".into(),
                }
            }
        }
    }
}

pub fn run_daemon() -> Result<()> {
    let config = Config::load_or_create()?;
    let (palette, watched_path) = Palette::load_auto(&config.resolved_palette_path());
    let theme = ThemeState::new(palette, watched_path, config.theme.transition_ms);

    let conn = Connection::connect_to_env().context("Failed to connect to Wayland display")?;
    let (globals, event_queue) = registry_queue_init::<AppState>(&conn)?;
    let qh = event_queue.handle();

    let dnd_manager: Option<wl_data_device_manager::WlDataDeviceManager> =
        globals.bind(&qh, 1..=3, ()).ok();
    let (drop_tx, drop_rx) = channel::channel::<DndDropMsg>();
    let (fs_rx_opt, has_hypr_socket2) = spawn_hyprland_fullscreen_watcher();

    let mut sys = SystemBackend::new();
    sys.set_media_prefs(config.media.preferred_player.clone(), config.media.ignore_browsers);
    let mut lyrics = LyricsProvider::new();
    lyrics.set_preferred_provider(LyricsProviderId::from_str_loose(&config.media.lyrics_provider));

    let mut app = AppState {
        registry_state: RegistryState::new(&globals),
        compositor_state: CompositorState::bind(&globals, &qh)
            .context("wl_compositor not available")?,
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).context("wl_shm not available")?,
        layer_shell: LayerShell::bind(&globals, &qh)
            .context("zwlr_layer_shell_v1 not available on this compositor")?,
        pointer: None,
        keyboard: None,
        cursor_shape_manager: CursorShapeManager::bind(&globals, &qh).ok(),
        cursor_shape_device: None,
        last_press_serial: 0,
        dnd: DndState {
            manager: dnd_manager,
            device: None,
            offer_mimes: HashMap::new(),
            active_offer: None,
            outgoing_source: None,
            outgoing_uri_list: None,
            outgoing_plain: None,
            drop_tx,
        },
        config,
        theme,
        fonts: FontEngine::new(),
        sys,
        assets: MediaAssets::new(),
        cava: CavaEngine::new(),
        lyrics,
        shelf: FileShelf::default(),
        timer: FocusTimer::default(),
        ov: OverviewBackend::new(),
        last_cap_gen: 0,
        started_at: Instant::now(),
        surfaces: Vec::new(),
        last_active_output: None,
        gaming_frozen: false,
        has_hypr_socket2,
        should_quit: false,
    };

    let mut event_loop: EventLoop<AppState> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn, event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| anyhow::anyhow!("Failed to register WaylandSource: {:?}", e))?;

    // IPC Channel
    let ipc_rx = ipc::spawn_ipc_server()?;
    let qh_ipc = qh.clone();
    loop_handle
        .insert_source(ipc_rx, move |event, _, state| {
            if let channel::Event::Msg((cmd, stream)) = event {
                let resp = state.handle_ipc(cmd, &qh_ipc);
                ipc::send_response(stream, &resp);
            }
        })
        .map_err(|e| anyhow::anyhow!("Failed to register IPC channel: {:?}", e))?;

    // D&D Drop Completion Channel
    let qh_dnd = qh.clone();
    loop_handle
        .insert_source(drop_rx, move |event, _, state| {
            if let channel::Event::Msg(DndDropMsg::Received {
                offer,
                mime,
                payload,
            }) = event
            {
                offer.finish();
                offer.destroy();
                if mime.contains("uri-list") {
                    state.shelf.add_uri_list(&payload);
                } else {
                    let trimmed = payload.trim();
                    if trimmed.starts_with('/') && PathBuf::from(trimmed).exists() {
                        state.shelf.add_path(PathBuf::from(trimmed));
                    }
                }
                let now = Instant::now();
                for idx in 0..state.surfaces.len() {
                    state.surfaces[idx].island.drag_over_active = false;
                    if state.config.mode.style == IslandMode::DynamicIsland {
                        state.surfaces[idx].island.set_ios_tab(IosTab::Shelf, now, &state.config);
                    }
                    state.schedule_redraw(idx, &qh_dnd);
                }
            }
        })
        .map_err(|e| anyhow::anyhow!("Failed to register D&D drop channel: {:?}", e))?;

    // Hyprland Native Event Socket Watcher (0.00% CPU while blocked on read; instant Gaming Freeze / Wake!)
    if let Some(fs_rx) = fs_rx_opt {
        let qh_fs = qh.clone();
        loop_handle
            .insert_source(fs_rx, move |event, _, state| {
                if let channel::Event::Msg(is_fs) = event {
                    state.apply_fullscreen_state(is_fs, &qh_fs);
                }
            })
            .map_err(|e| anyhow::anyhow!("Failed to register fullscreen watcher: {:?}", e))?;
    }

    // Adaptive Heartbeat Timer:
    // - Gaming Fullscreen Freeze: 0% CPU (sleeps 60s on Hyprland event-driven, or 3s check on Niri/KDE)
    // - Low-Profile Lyrics Active: ~4 FPS (250ms) crisp text ticks with zero 60 FPS GPU compositor churn
    // - Normal Active: 500ms gentle check
    let qh_timer = qh.clone();
    loop_handle
        .insert_source(Timer::from_duration(Duration::from_millis(500)), move |_, _, state| {
            // === COMPLETE FULLSCREEN GAMING FREEZE: STOP ALL PROCESSING ===
            if state.gaming_frozen {
                if !state.config.trigger.hide_in_fullscreen {
                    state.exit_fullscreen_freeze(&qh_timer);
                    return TimeoutAction::ToDuration(Duration::from_millis(500));
                }
                if state.has_hypr_socket2 {
                    // Hyprland `.socket2.sock` wakes us immediately on fullscreen>>0 -> sleep deeply!
                    return TimeoutAction::ToDuration(Duration::from_secs(60));
                }
                // Non-Hyprland fallback (Niri / KDE): single lightweight check every 3s
                let still_fs = crate::system::query_fullscreen_active();
                if !still_fs {
                    state.exit_fullscreen_freeze(&qh_timer);
                    return TimeoutAction::ToDuration(Duration::from_millis(500));
                }
                return TimeoutAction::ToDuration(Duration::from_secs(3));
            }

            let now = Instant::now();
            let low_prof = state.config.appearance.low_profile;
            let theme_changed = state
                .theme
                .check_file_changed(&state.config.resolved_palette_path(), now);
            let mut shelf_added = false;
            for p in state.sys.take_pending_shelf_paths() {
                if state.shelf.add_path(p) {
                    shelf_added = true;
                }
            }
            let timer_ticked = state.timer.tick(now) || shelf_added;
            state.fonts.unload_idle_fonts(now);
            state.sys.sync_recorder_state();

            let is_ios = state.config.mode.style == IslandMode::DynamicIsland;
            let any_visible = state.surfaces.iter().any(|s| s.island.is_visible(&state.config));
            let any_manual_hidden = state.surfaces.iter().all(|s| s.island.manual_hidden);
            let any_perf_open = is_ios
                && state
                    .surfaces
                    .iter()
                    .any(|s| s.island.is_open && s.island.ios_tab == IosTab::Performance);
            let ios_poll_changed = if is_ios && !any_manual_hidden {
                let interval = if any_perf_open {
                    550
                } else if low_prof {
                    2200
                } else if any_visible {
                    700
                } else {
                    1250
                };
                state.sys.poll_dash_if_due(any_perf_open, interval, low_prof)
            } else {
                false
            };

            if state.config.trigger.hide_in_fullscreen && state.sys.dash.fullscreen_active {
                state.enter_fullscreen_freeze();
                return TimeoutAction::ToDuration(if state.has_hypr_socket2 {
                    Duration::from_secs(60)
                } else {
                    Duration::from_secs(3)
                });
            }

            let any_cava_needed = !low_prof
                && state.surfaces.iter().any(|s| {
                    if is_ios {
                        s.island.is_open
                            && s.island.ios_tab == IosTab::Media
                            && state.sys.dash.media_playing
                    } else {
                        s.island.is_visible(&state.config)
                            && !s.island.settings_open
                            && state.config.tabs.order.get(s.island.active_tab).copied()
                                == Some(TabId::Media)
                    }
                });
            if !any_cava_needed {
                state.cava.set_active(false);
            }
            let any_overview_open = is_ios
                && state
                    .surfaces
                    .iter()
                    .any(|s| s.island.is_open && s.island.ios_tab == IosTab::Overview);
            state.ov.set_capture_active(any_overview_open);
            let cur_cap_gen = state.ov.capture_generation();
            let cap_updated = any_overview_open && cur_cap_gen != state.last_cap_gen;
            if cap_updated {
                state.last_cap_gen = cur_cap_gen;
            }

            let pos_ms = (state.sys.dash.live_media_pos_sec() * 1000.0).round() as i64;
            let cur_lyric_key = state
                .lyrics
                .active_line_key(pos_ms, state.sys.dash.live_media_progress());

            let mut want_30fps_cadence = false;
            let mut any_low_prof_lyrics = false;

            for idx in 0..state.surfaces.len() {
                let should_redraw = {
                    let s = &state.surfaces[idx];
                    if s.island.manual_hidden && s.committed_hidden && !s.island.is_animating() {
                        false
                    } else {
                        let vis = s.island.is_visible(&state.config);
                        let active_tab = state
                            .config
                            .tabs
                            .order
                            .get(s.island.active_tab)
                            .copied()
                            .unwrap_or(TabId::Dash);
                        let showing_lyrics = vis
                            && state.sys.dash.media_playing
                            && ((is_ios
                                && ((s.island.is_open && s.island.ios_tab == IosTab::Media)
                                    || (!s.island.is_open && s.island.ios_lyrics_mode)))
                                || (!is_ios && !s.island.settings_open && active_tab == TabId::Media));
                        let showing_compact_anim = is_ios
                            && vis
                            && !s.island.is_open
                            && (state.sys.dash.media_playing || state.sys.utils.recording);

                        if low_prof {
                            if showing_lyrics {
                                any_low_prof_lyrics = true;
                            }
                            let lyric_line_changed =
                                showing_lyrics && s.last_drawn_lyric_key != Some(cur_lyric_key);
                            lyric_line_changed
                                || ios_poll_changed
                                || timer_ticked
                                || theme_changed
                                || cap_updated
                                || state.sys.utils.recording
                                || state.sys.active_osd_live().is_some()
                        } else {
                            if showing_lyrics || showing_compact_anim || state.cava.is_active() {
                                want_30fps_cadence = true;
                            }
                            let need_wake_check = is_ios
                                && (!s.committed_hidden
                                    || ios_poll_changed
                                    || timer_ticked
                                    || theme_changed
                                    || state.sys.dash.media_playing
                                    || state.sys.utils.recording
                                    || state.sys.active_osd_live().is_some());
                            want_30fps_cadence
                                || need_wake_check
                                || theme_changed
                                || cap_updated
                                || timer_ticked
                                || vis
                        }
                    }
                };
                if should_redraw {
                    state.schedule_redraw(idx, &qh_timer);
                }
            }

            let next_ms = if !low_prof && want_30fps_cadence {
                33 // Crisp 30 FPS steady-state lyrics/EQ (never 144/165Hz iGPU burn!)
            } else if any_perf_open {
                550 // Smooth continuous rolling graph updates while Perf tab is open
            } else if any_overview_open {
                500 // Gentle Overview preview check (0% CPU/GPU when closed!)
            } else if low_prof && any_low_prof_lyrics {
                350 // Pure CPU line-change check (0 Wayland/GPU commits between lyric lines!)
            } else if low_prof {
                1000
            } else {
                500
            };
            TimeoutAction::ToDuration(Duration::from_millis(next_ms))
        })
        .map_err(|e| anyhow::anyhow!("Failed to register 1Hz timer: {:?}", e))?;

    info!(
        concat!("rustxia-island v", env!("CARGO_PKG_VERSION"), " running (mode={}, opacity={}%)"),
        app.config.mode.style.label(),
        (app.config.appearance.opacity * 100.0).round() as u8
    );

    while !app.should_quit {
        event_loop.dispatch(None, &mut app)?;
    }

    let _ = std::fs::remove_file(ipc::socket_path());
    Ok(())
}



/// Connects to Hyprland's native `.socket2.sock` event stream on a sleeping thread (0.00% CPU).
/// Immediately pushes `true` / `false` fullscreen transitions so Gaming Freeze needs ZERO polling!
fn spawn_hyprland_fullscreen_watcher() -> (Option<channel::Channel<bool>>, bool) {
    let Ok(his) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") else {
        return (None, false);
    };
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sock_path = PathBuf::from(runtime)
        .join("hypr")
        .join(&his)
        .join(".socket2.sock");
    if !sock_path.exists() {
        return (None, false);
    }

    let (tx, rx) = channel::channel::<bool>();
    let spawned = thread::Builder::new()
        .name("rustxia-hypr-fs".into())
        .spawn(move || {
            let mut last_fs = crate::system::query_fullscreen_active();
            if last_fs {
                let _ = tx.send(true);
            }
            loop {
                let Ok(stream) = UnixStream::connect(&sock_path) else {
                    thread::sleep(Duration::from_secs(2));
                    continue;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 {
                        break;
                    }
                    let interesting = line.starts_with("fullscreen>>")
                        || line.starts_with("workspace>>")
                        || line.starts_with("workspacev2>>")
                        || line.starts_with("activewindow>>")
                        || line.starts_with("activewindowv2>>")
                        || line.starts_with("closewindow>>")
                        || line.starts_with("focusedmon>>");
                    if interesting {
                        let now_fs = crate::system::query_fullscreen_active();
                        if now_fs != last_fs {
                            last_fs = now_fs;
                            if tx.send(now_fs).is_err() {
                                return;
                            }
                        }
                    }
                    line.clear();
                }
                thread::sleep(Duration::from_secs(1));
            }
        })
        .is_ok();

    if spawned {
        (Some(rx), true)
    } else {
        (None, false)
    }
}

fn union_rect(
    a: Option<(i32, i32, i32, i32)>,
    b: Option<(i32, i32, i32, i32)>,
) -> Option<(i32, i32, i32, i32)> {
    match (a, b) {
        (Some(ra), Some(rb)) => Some((
            ra.0.min(rb.0),
            ra.1.min(rb.1),
            ra.2.max(rb.2),
            ra.3.max(rb.3),
        )),
        (Some(r), None) | (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

fn query_focused_monitor() -> Option<String> {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        if let Ok(output) = Command::new("hyprctl").args(["monitors", "-j"]).output() {
            if output.status.success() {
                if let Ok(monitors) = serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout) {
                    if let Some(name) = monitors
                        .into_iter()
                        .find(|m| m.get("focused").and_then(|v| v.as_bool()) == Some(true))
                        .and_then(|m| m.get("name").and_then(|v| v.as_str()).map(String::from))
                    {
                        return Some(name);
                    }
                }
            }
        }
    }
    if std::env::var_os("NIRI_SOCKET").is_some() {
        if let Ok(output) = Command::new("niri").args(["msg", "-j", "focused-output"]).output() {
            if output.status.success() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    if let Some(name) = val.get("name").and_then(|v| v.as_str()) {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    None
}

// =============================================================================
// Native Wayland Drag-and-Drop Dispatch (Drag-IN to Shelf & Drag-OUT from Shelf)
// =============================================================================

impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for AppState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_data_device_manager::WlDataDeviceManager,
        _event: wl_data_device_manager::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for AppState {
    fn event(
        state: &mut Self,
        proxy: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state
                .dnd
                .offer_mimes
                .entry(proxy.id().protocol_id())
                .or_default()
                .push(mime_type);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for AppState {
    fn event(
        state: &mut Self,
        _proxy: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _data: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let now = Instant::now();
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.dnd.offer_mimes.insert(id.id().protocol_id(), Vec::new());
            }
            wl_data_device::Event::Enter {
                serial,
                surface,
                x: _,
                y: _,
                id,
            } => {
                let sid = surface.id().protocol_id();
                if let Some(offer) = id {
                    let oid = offer.id().protocol_id();
                    let chosen = state.dnd.offer_mimes.get(&oid).and_then(|mimes| {
                        if mimes.iter().any(|m| m == "text/uri-list") {
                            Some("text/uri-list".to_string())
                        } else if mimes.iter().any(|m| m.starts_with("text/plain")) {
                            mimes
                                .iter()
                                .find(|m| m.starts_with("text/plain"))
                                .cloned()
                        } else {
                            None
                        }
                    });

                    if let Some(mime) = chosen {
                        offer.accept(serial, Some(mime.clone()));
                        offer.set_actions(
                            wl_data_device_manager::DndAction::Copy
                                | wl_data_device_manager::DndAction::Move,
                            wl_data_device_manager::DndAction::Copy,
                        );
                        state.dnd.active_offer = Some((offer, mime, sid));

                        // Auto-expand Dynamic Island to Shelf dropzone!
                        if let Some(idx) = state.surfaces.iter().position(|s| s.surface_id() == sid) {
                            state.surfaces[idx].island.drag_over_active = true;
                            if state.config.mode.style == IslandMode::DynamicIsland {
                                state.surfaces[idx].island.set_ios_tab(IosTab::Shelf, now, &state.config);
                                state.surfaces[idx].island.set_open(true, now, &state.config);
                            }
                            state.schedule_redraw(idx, qh);
                        }
                    } else {
                        offer.accept(serial, None);
                    }
                }
            }
            wl_data_device::Event::Motion { .. } => {}
            wl_data_device::Event::Leave => {
                if let Some((offer, _, sid)) = state.dnd.active_offer.take() {
                    state.dnd.offer_mimes.remove(&offer.id().protocol_id());
                    offer.destroy();
                    if let Some(idx) = state.surfaces.iter().position(|s| s.surface_id() == sid) {
                        state.surfaces[idx].island.drag_over_active = false;
                        state.schedule_redraw(idx, qh);
                    }
                }
            }
            wl_data_device::Event::Drop => {
                if let Some((offer, mime, _sid)) = state.dnd.active_offer.take() {
                    state.dnd.offer_mimes.remove(&offer.id().protocol_id());
                    if let Ok((mut read_end, write_end)) = UnixStream::pair() {
                        offer.receive(mime.clone(), write_end.as_fd());
                        drop(write_end);
                        let _ = conn.flush();

                        let tx = state.dnd.drop_tx.clone();
                        thread::Builder::new()
                            .name("rustxia-dnd-read".into())
                            .spawn(move || {
                                let _ = read_end.set_read_timeout(Some(Duration::from_secs(3)));
                                let mut buf = String::new();
                                let _ = read_end.read_to_string(&mut buf);
                                let _ = tx.send(DndDropMsg::Received {
                                    offer,
                                    mime,
                                    payload: buf,
                                });
                            })
                            .ok();
                    } else {
                        offer.destroy();
                    }
                }
            }
            wl_data_device::Event::Selection { id } => {
                if let Some(offer) = id {
                    state.dnd.offer_mimes.remove(&offer.id().protocol_id());
                    offer.destroy();
                }
            }
            _ => {}
        }
    }

    event_created_child!(AppState, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for AppState {
    fn event(
        state: &mut Self,
        proxy: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let payload = if mime_type.contains("uri-list") {
                    state.dnd.outgoing_uri_list.clone().unwrap_or_default()
                } else {
                    state.dnd.outgoing_plain.clone().unwrap_or_default()
                };
                thread::Builder::new()
                    .name("rustxia-dnd-send".into())
                    .spawn(move || {
                        let mut file = File::from(fd);
                        let _ = file.write_all(payload.as_bytes());
                    })
                    .ok();
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                proxy.destroy();
                state.dnd.outgoing_source = None;
                state.dnd.outgoing_uri_list = None;
                state.dnd.outgoing_plain = None;
                state.shelf.status_hint = None;
                state.schedule_all_redraws(qh);
            }
            _ => {}
        }
    }
}

// =============================================================================
// SCTK Wayland Protocol Handlers
// =============================================================================

impl CompositorHandler for AppState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let id = surface.id().protocol_id();
        if let Some(idx) = self.surfaces.iter().position(|s| s.surface_id() == id) {
            self.surfaces[idx].scale = new_factor.max(1);
            self.surfaces[idx].pool = None;
            self.schedule_redraw(idx, qh);
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if self.gaming_frozen {
            return;
        }
        let id = surface.id().protocol_id();
        if let Some(idx) = self.surfaces.iter().position(|s| s.surface_id() == id) {
            self.surfaces[idx].frame_pending = false;
            self.render_monitor(idx, qh);
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for AppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let name = self
            .output_state
            .info(&output)
            .and_then(|i| i.name)
            .unwrap_or_else(|| format!("output-{}", output.id().protocol_id()));
        self.spawn_surface_for_output(qh, output, name);
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let name = self
            .output_state
            .info(&output)
            .and_then(|i| i.name)
            .unwrap_or_else(|| format!("output-{}", output.id().protocol_id()));
        if let Some(mon) = self.surfaces.iter_mut().find(|s| s.output == output) {
            mon.output_name = name;
        } else {
            self.spawn_surface_for_output(qh, output, name);
        }
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if let Some(pos) = self.surfaces.iter().position(|s| s.output == output) {
            self.surfaces.remove(pos);
        }
    }
}

impl LayerShellHandler for AppState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let id = layer.wl_surface().id().protocol_id();
        if let Some(pos) = self.surfaces.iter().position(|s| s.surface_id() == id) {
            self.surfaces.remove(pos);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if self.gaming_frozen {
            return;
        }
        let id = layer.wl_surface().id().protocol_id();
        if let Some(idx) = self.surfaces.iter().position(|s| s.surface_id() == id) {
            let (def_w, def_h) = self.desired_surface_size_for(self.surfaces[idx].island.is_open, self.surfaces[idx].island.drag_over_active, self.surfaces[idx].island.ios_tab);
            let mon = &mut self.surfaces[idx];
            mon.width = if configure.new_size.0 > 0 {
                configure.new_size.0
            } else {
                def_w.max(1)
            };
            mon.height = if configure.new_size.1 > 0 {
                configure.new_size.1
            } else {
                def_h.max(1)
            };
            mon.configured = true;
            mon.last_input_region = None;
            mon.pool = None;
            self.render_monitor(idx, qh);
        }
    }
}

impl SeatHandler for AppState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.dnd.device.is_none() {
            if let Some(mgr) = &self.dnd.manager {
                self.dnd.device = Some(mgr.get_data_device(&seat, qh, ()));
            }
        }
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                if let Some(ref csm) = self.cursor_shape_manager {
                    self.cursor_shape_device = Some(csm.get_shape_device(&ptr, qh));
                }
                self.pointer = Some(ptr);
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
        if self.dnd.device.is_none() {
            if let Some(mgr) = &self.dnd.manager {
                self.dnd.device = Some(mgr.get_data_device(&seat, qh, ()));
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(dev) = self.cursor_shape_device.take() {
                dev.destroy();
            }
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
        if capability == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}
}

impl PointerHandler for AppState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if self.gaming_frozen {
            return;
        }
        let now = Instant::now();

        for event in events {
            let sid = event.surface.id().protocol_id();
            let Some(idx) = self.surfaces.iter().position(|s| s.surface_id() == sid) else {
                continue;
            };

            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            let surface_w = self.surfaces[idx].width as f32;
            let geom = self.surfaces[idx].island.panel_geometry(surface_w, &self.config);
            let mut dirty = false;

            match event.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some(ref dev) = self.cursor_shape_device {
                        dev.set_shape(serial, CursorShape::Default);
                    }
                    self.last_active_output = Some(self.surfaces[idx].output_name.clone());
                    let action = self.surfaces[idx]
                        .interaction
                        .on_pointer_enter(x, y, geom, &self.config, now);
                    if let InteractionAction::SetOpen(open) = action {
                        self.surfaces[idx].island.set_open(open, now, &self.config);
                    }
                    dirty = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.surfaces[idx].island.hovered_target = None;
                    self.surfaces[idx].island.active_slider = None;
                    if self.surfaces[idx].island.dragging_overview_win.is_none() {
                        let action = self.surfaces[idx].interaction.on_pointer_leave(&self.config, now);
                        if let InteractionAction::SetOpen(open) = action {
                            self.surfaces[idx].island.set_open(open, now, &self.config);
                        }
                    }
                    dirty = true;
                }
                PointerEventKind::Motion { .. } => {
                    if let Some((_, _, _, origin, ref mut cur_pos, ref mut is_drag)) =
                        self.surfaces[idx].island.dragging_overview_win
                    {
                        *cur_pos = (x, y);
                        if (x - origin.0).hypot(y - origin.1) > 6.0 {
                            *is_drag = true;
                        }
                        self.surfaces[idx].interaction.ios_leave_grace_at = None;
                        dirty = true;
                    } else if self.surfaces[idx].interaction.secondary_drag_active {
                        let (ox, oy) = self.surfaces[idx].interaction.secondary_drag_origin;
                        let dx = x - ox;
                        let dy = y - oy;
                        if dx.abs() > 16.0 || dy.abs() > 16.0 {
                            let mut count = 0usize;
                            if self.sys.utils.recording { count += 1; }
                            if self.timer.is_active() { count += 1; }
                            if !self.shelf.is_empty() { count += 1; }
                            if self.sys.utils.idle_inhibit { count += 1; }
                            if count >= 2 {
                                let delta = if dx.abs() >= dy.abs() {
                                    if dx > 0.0 { 1 } else { -1 }
                                } else if dy > 0.0 {
                                    1
                                } else {
                                    -1
                                };
                                self.surfaces[idx]
                                    .island
                                    .cycle_secondary(delta, count, now, &self.config);
                                self.surfaces[idx].interaction.secondary_drag_origin = (x, y);
                                dirty = true;
                            }
                        }
                    } else if let Some(item_i) = self.surfaces[idx].interaction.shelf_drag_candidate {
                        let (sx, sy) = self.surfaces[idx].interaction.drag_start;
                        if (x - sx).hypot(y - sy) > 8.0 {
                            self.surfaces[idx].interaction.shelf_drag_candidate = None;
                            self.start_shelf_drag_out(idx, item_i, qh);
                            dirty = true;
                        }
                    } else if let Some(slider_id) = self.surfaces[idx].island.active_slider {
                        self.execute_interactive_action(idx, slider_id, x, now, qh);
                        dirty = true;
                    } else {
                        let prev_pill = self.surfaces[idx].interaction.hovering_ios_pill;
                        let prev_bub = self.surfaces[idx].interaction.hovering_ios_bubble;
                        let prev_wake = self.surfaces[idx].interaction.hovering_wake_strip;
                        let action = self.surfaces[idx]
                            .interaction
                            .on_pointer_motion(x, y, geom, &self.config, now);
                        if let InteractionAction::SetOpen(open) = action {
                            if self.surfaces[idx].island.is_open != open {
                                self.surfaces[idx].island.set_open(open, now, &self.config);
                                dirty = true;
                            }
                        }
                        if self.surfaces[idx].interaction.hovering_ios_pill != prev_pill
                            || self.surfaces[idx].interaction.hovering_ios_bubble != prev_bub
                            || self.surfaces[idx].interaction.hovering_wake_strip != prev_wake
                        {
                            dirty = true;
                        }
                    }

                    let new_hover = self.surfaces[idx]
                        .island
                        .hit_targets
                        .iter()
                        .rev()
                        .find(|t| t.rect.contains(x, y))
                        .map(|t| t.id);
                    if self.surfaces[idx].island.hovered_target != new_hover {
                        self.surfaces[idx].island.hovered_target = new_hover;
                        dirty = true;
                    }
                }
                PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                    self.last_press_serial = serial;
                    self.surfaces[idx].interaction.on_pointer_press(x, y);

                    let hit = self.surfaces[idx]
                        .island
                        .hit_targets
                        .iter()
                        .rev()
                        .find(|t| t.rect.contains(x, y))
                        .copied();

                    if hit.map(|t| t.id) != Some(InteractiveId::PerfWindowInput)
                        && self.finish_perf_win_edit(true)
                    {
                        dirty = true;
                    }
                    if let Some(target) = hit {
                        // Don't spawn ripples in Low-Profile mode or on tab/mode switches
                        if !self.config.appearance.low_profile && !matches!(
                            target.id,
                            InteractiveId::Tab(_)
                                | InteractiveId::IosSwitchTab(_)
                                | InteractiveId::ToggleSettings
                                | InteractiveId::SwitchMode(_)
                                | InteractiveId::IosExpandHub
                                | InteractiveId::IosBubbleClick
                                | InteractiveId::OverviewWinItem(_)
                                | InteractiveId::OverviewFocusWs(_)
                        ) {
                            self.surfaces[idx]
                                .island
                                .trigger_ripple(target.id, target.rect, x, y, now);
                        }
                        match target.id {
                            InteractiveId::SliderVolume
                            | InteractiveId::SliderBrightness
                            | InteractiveId::SliderMediaSeek
                            | InteractiveId::SliderOpacity
                            | InteractiveId::SliderRounding
                            | InteractiveId::SliderTopOffset => {
                                self.surfaces[idx].island.active_slider = Some(target.id);
                                self.execute_interactive_action(idx, target.id, x, now, qh);
                            }
                            InteractiveId::ShelfItem(item_i) => {
                                // Defer open until release so dragging > 8px starts native Wayland Drag-Out!
                                self.surfaces[idx].interaction.shelf_drag_candidate = Some(item_i);
                            }
                            _ => {
                                self.execute_interactive_action(idx, target.id, x, now, qh);
                            }
                        }
                        dirty = true;
                    } else if self.config.mode.style == IslandMode::DynamicIsland && !self.surfaces[idx].island.is_open {
                        // Left-press on detached bubble OR compact pill starts mouse-drag switching between Pomodoro <-> Recording!
                        let on_bub = geom.bubble_rect.map(|b| b.contains(x, y)).unwrap_or(false);
                        let on_pill = x >= geom.x && x <= geom.x + geom.width && y >= geom.y && y <= geom.y + geom.height;
                        if on_bub || on_pill {
                            self.surfaces[idx].interaction.secondary_drag_active = true;
                            self.surfaces[idx].interaction.secondary_drag_origin = (x, y);
                        }
                    } else if !self.surfaces[idx].island.is_open {
                        // Caelestia mode: clicking closed top-edge strip opens the dashboard
                        self.surfaces[idx].island.set_open(true, now, &self.config);
                        dirty = true;
                    } else {
                        let content = self.surfaces[idx].island.content_rect(surface_w, &self.config);
                        if content.contains(x, y) {
                            self.surfaces[idx].interaction.tab_drag_active = true;
                            self.surfaces[idx].interaction.tab_drag_start_x = x;
                        }
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                    // Right-clicking the Lyrics Provider button in Settings jumps directly back to Auto!
                    let right_hit = self.surfaces[idx]
                        .island
                        .hit_targets
                        .iter()
                        .rev()
                        .find(|t| t.rect.contains(x, y))
                        .map(|t| t.id);
                    if right_hit == Some(InteractiveId::CycleLyricsProvider) {
                        self.config.media.lyrics_provider = "auto".into();
                        self.save_config_silent();
                        self.lyrics.set_preferred_provider(LyricsProviderId::Auto);
                        self.lyrics.set_track(
                            &self.sys.dash.media_artist,
                            &self.sys.dash.media_title,
                            &self.sys.dash.media_album,
                            self.sys.dash.media_len_sec,
                        );
                        for s in &mut self.surfaces {
                            s.island.lyrics_scroll_initialized = false;
                            s.island.lyrics_wrap_cache = None;
                        }
                        dirty = true;
                    } else if self.config.mode.style == IslandMode::DynamicIsland {
                        if self.surfaces[idx].island.is_open {
                            self.surfaces[idx].island.set_open(false, now, &self.config);
                        } else {
                            let on_bub = geom.bubble_rect.map(|b| b.contains(x, y)).unwrap_or(false);
                            let target_tab = if on_bub {
                                if !self.shelf.is_empty() && !self.timer.is_active() && !self.sys.utils.recording {
                                    IosTab::Shelf
                                } else {
                                    IosTab::Tools
                                }
                            } else if self.sys.dash.media_title != "Nothing Playing" {
                                IosTab::Media
                            } else if self.sys.utils.recording || self.timer.is_active() {
                                IosTab::Tools
                            } else if !self.shelf.is_empty() {
                                IosTab::Shelf
                            } else {
                                self.surfaces[idx].island.ios_tab
                            };
                            self.surfaces[idx].island.set_ios_tab(target_tab, now, &self.config);
                            self.surfaces[idx].island.set_open(true, now, &self.config);
                        }
                        dirty = true;
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_MIDDLE => {
                    if self.config.mode.style == IslandMode::DynamicIsland {
                        let closing = self.surfaces[idx].island.is_open
                            && self.surfaces[idx].island.ios_tab == IosTab::Overview;
                        if closing {
                            self.surfaces[idx].island.set_open(false, now, &self.config);
                        } else {
                            self.ov.refresh_if_due(true);
                            self.surfaces[idx]
                                .island
                                .set_ios_tab(IosTab::Overview, now, &self.config);
                            self.surfaces[idx].island.set_open(true, now, &self.config);
                        }
                    } else {
                        self.sys.reset_calendar_today();
                    }
                    dirty = true;
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                    self.surfaces[idx].island.active_slider = None;
                    if let Some((win_i, addr, _, _, drag_pos, was_dragged)) =
                        self.surfaces[idx].island.dragging_overview_win.take()
                    {
                        let snap = self.ov.snapshot();
                        if was_dragged {
                            let drop_pt = if x > 0.5 || y > 0.5 { (x, y) } else { drag_pos };
                            let src_ws = snap.windows.get(win_i).map(|w| w.workspace_id).unwrap_or(-1);
                            // Check if dropped onto another window in the SAME workspace -> atomic swap!
                            let target_win = self.surfaces[idx]
                                .island
                                .hit_targets
                                .iter()
                                .rev()
                                .find_map(|t| match t.id {
                                    InteractiveId::OverviewWinItem(di)
                                        if di != win_i && t.rect.contains(drop_pt.0, drop_pt.1) =>
                                    {
                                        snap.windows.get(di).cloned()
                                    }
                                    _ => None,
                                });
                            if let Some(dst_w) = target_win {
                                if dst_w.workspace_id == src_ws {
                                    self.ov.swap_windows(addr, dst_w.address);
                                } else {
                                    self.ov.move_window_to_workspace(addr, dst_w.workspace_id, self.config.trigger.overview_follow_moved);
                                }
                            } else if let Some(ws_id) = self.surfaces[idx]
                                .island
                                .hit_targets
                                .iter()
                                .find_map(|t| match t.id {
                                    InteractiveId::OverviewFocusWs(id)
                                        if t.rect.contains(drop_pt.0, drop_pt.1) =>
                                    {
                                        Some(id)
                                    }
                                    _ => None,
                                })
                            {
                                self.ov.move_window_to_workspace(addr, ws_id, self.config.trigger.overview_follow_moved);
                            }
                        } else {
                            let ws_id = snap.windows.get(win_i).map(|w| w.workspace_id).unwrap_or(1);
                            self.surfaces[idx].island.set_open(false, now, &self.config);
                            self.ov.focus_window(addr, ws_id);
                        }
                        dirty = true;
                    }
                    // If user clicked a Shelf item without dragging, open it with xdg-open
                    if let Some(item_i) = self.surfaces[idx].interaction.shelf_drag_candidate.take() {
                        self.shelf.open_item(item_i);
                        dirty = true;
                    }
                    if self.surfaces[idx].interaction.tab_drag_active {
                        let dx = x - self.surfaces[idx].interaction.tab_drag_start_x;
                        let threshold = self.surfaces[idx].island.width.value() * 0.1;
                        if dx < -threshold {
                            self.surfaces[idx].island.step_tab(1, now, &self.config);
                            dirty = true;
                        } else if dx > threshold {
                            self.surfaces[idx].island.step_tab(-1, now, &self.config);
                            dirty = true;
                        }
                    }
                    self.surfaces[idx].interaction.on_pointer_release();
                }
                PointerEventKind::Axis {
                    vertical,
                    horizontal,
                    ..
                } => {
                    let v_delta = if vertical.absolute.abs() > 0.01 {
                        vertical.absolute
                    } else {
                        vertical.discrete as f64 * 15.0
                    };
                    let h_delta = if horizontal.absolute.abs() > 0.01 {
                        horizontal.absolute
                    } else {
                        horizontal.discrete as f64 * 15.0
                    };
                    let delta = if h_delta.abs() > v_delta.abs() {
                        h_delta
                    } else {
                        v_delta
                    };

                    let on_ios_tab_bar = self.config.mode.style == IslandMode::DynamicIsland
                        && self.surfaces[idx].island.is_open
                        && (matches!(
                            self.surfaces[idx].island.hovered_target,
                            Some(InteractiveId::IosSwitchTab(_))
                        ) || (x >= geom.x
                            && x <= geom.x + geom.width
                            && y >= geom.y
                            && y < geom.y + 54.0));

                    if self.config.mode.style == IslandMode::DynamicIsland
                        && self.surfaces[idx].island.is_open
                        && self.surfaces[idx].island.ios_tab == IosTab::Shelf
                        && !on_ios_tab_bar
                        && y >= geom.y + 54.0
                        && delta.abs() > 0.1
                    {
                        let max_off = self.shelf.items.len().saturating_sub(1);
                        if delta > 0.0 {
                            self.surfaces[idx].island.shelf_scroll_offset =
                                (self.surfaces[idx].island.shelf_scroll_offset + 1).min(max_off);
                        } else {
                            self.surfaces[idx].island.shelf_scroll_offset =
                                self.surfaces[idx].island.shelf_scroll_offset.saturating_sub(1);
                        }
                        dirty = true;
                    } else {
                    match self.surfaces[idx].island.hovered_target {
                        Some(InteractiveId::SliderVolume) => {
                            let step = if delta < 0.0 { 0.05 } else { -0.05 };
                            self.sys.set_volume(self.sys.utils.volume_pct + step);
                            dirty = true;
                        }
                        Some(InteractiveId::SliderBrightness) => {
                            let step = if delta < 0.0 { 0.05 } else { -0.05 };
                            self.sys.set_brightness(self.sys.utils.brightness_pct + step);
                            dirty = true;
                        }
                        Some(InteractiveId::SliderOpacity) => {
                            let step = if delta < 0.0 { 0.04 } else { -0.04 };
                            self.config.appearance.opacity =
                                (self.config.appearance.opacity + step).clamp(0.25, 1.0);
                            self.save_config_silent();
                            dirty = true;
                        }
                        Some(InteractiveId::SliderRounding) => {
                            let step = if delta < 0.0 { 2.0 } else { -2.0 };
                            self.config.appearance.rounding =
                                (self.config.appearance.rounding + step).clamp(0.0, 36.0);
                            self.save_config_silent();
                            dirty = true;
                        }
                        Some(
                            InteractiveId::PerfWindowInput
                            | InteractiveId::PerfWindowDec
                            | InteractiveId::PerfWindowInc,
                        ) => {
                            let step = if delta < 0.0 { 10 } else { -10 };
                            self.step_perf_win_secs(step);
                            dirty = true;
                        }
                        Some(InteractiveId::SliderTopOffset) => {
                            let step = if delta < 0.0 { 2.0 } else { -2.0 };
                            self.config.appearance.ios_top_offset =
                                (self.config.appearance.ios_top_offset + step).clamp(0.0, 48.0);
                            self.surfaces[idx].last_input_region = None;
                            self.save_config_silent();
                            dirty = true;
                        }
                        Some(
                            InteractiveId::CalPrevMonth
                            | InteractiveId::CalNextMonth
                            | InteractiveId::CalToday,
                        ) => {
                            if delta > 0.5 {
                                self.sys.step_calendar_month(1);
                                dirty = true;
                            } else if delta < -0.5 {
                                self.sys.step_calendar_month(-1);
                                dirty = true;
                            }
                        }
                        _ => {
                            if self.config.mode.style == IslandMode::DynamicIsland
                                && !self.surfaces[idx].island.is_open
                                && delta.abs() > 0.1
                            {
                                let on_bub = geom.bubble_rect.map(|b| b.contains(x, y)).unwrap_or(false);
                                let cooldown_ok = self.surfaces[idx]
                                    .island
                                    .last_scroll_toggle
                                    .map(|t| now.saturating_duration_since(t) >= Duration::from_millis(200))
                                    .unwrap_or(true);
                                if cooldown_ok {
                                    self.surfaces[idx].island.last_scroll_toggle = Some(now);
                                    if on_bub {
                                        // Scroll on detached bubble also cycles Pomodoro <-> Recording!
                                        let mut count = 0usize;
                                        if self.sys.utils.recording { count += 1; }
                                        if self.timer.is_active() { count += 1; }
                                        if !self.shelf.is_empty() { count += 1; }
                                        if self.sys.utils.idle_inhibit { count += 1; }
                                        let dir = if delta > 0.0 { 1 } else { -1 };
                                        self.surfaces[idx].island.cycle_secondary(dir, count, now, &self.config);
                                        dirty = true;
                                    } else {
                                        // 1 scroll-wheel notch on the compact pill toggles One-Line Glowing Lyrics mode!
                                        let next = !self.surfaces[idx].island.ios_lyrics_mode;
                                        self.surfaces[idx].island.ios_lyrics_mode = next;
                                        if next {
                                            self.lyrics.set_track(
                                                &self.sys.dash.media_artist,
                                                &self.sys.dash.media_title,
                                                &self.sys.dash.media_album,
                                                self.sys.dash.media_len_sec,
                                            );
                                        }
                                        dirty = true;
                                    }
                                }
                            } else {
                                let tab_rects =
                                    self.surfaces[idx].island.tab_rects(surface_w, &self.config);
                                if on_ios_tab_bar || tab_rects.iter().any(|r| r.contains(x, y)) {
                                    if delta > 0.5 {
                                        self.surfaces[idx].island.step_tab(1, now, &self.config);
                                        dirty = true;
                                    } else if delta < -0.5 {
                                        self.surfaces[idx].island.step_tab(-1, now, &self.config);
                                        dirty = true;
                                    }
                                }
                            }
                        }
                    }
                    }
                }
                _ => {}
            }

            if dirty {
                self.schedule_redraw(idx, qh);
            }
        }
    }
}


impl Dispatch<wl_keyboard::WlKeyboard, ()> for AppState {
    fn event(
        state: &mut Self,
        _proxy: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                let Some(idx) = state.surfaces.iter().position(|s| s.island.perf_win_editing) else {
                    return;
                };
                let digit = match key {
                    2 => Some('1'),
                    3 => Some('2'),
                    4 => Some('3'),
                    5 => Some('4'),
                    6 => Some('5'),
                    7 => Some('6'),
                    8 => Some('7'),
                    9 => Some('8'),
                    10 => Some('9'),
                    11 => Some('0'),
                    71 => Some('7'),
                    72 => Some('8'),
                    73 => Some('9'),
                    75 => Some('4'),
                    76 => Some('5'),
                    77 => Some('6'),
                    79 => Some('1'),
                    80 => Some('2'),
                    81 => Some('3'),
                    82 => Some('0'),
                    _ => None,
                };
                if let Some(ch) = digit {
                    let isl = &mut state.surfaces[idx].island;
                    if isl.perf_win_select_all {
                        isl.perf_win_buf.clear();
                        isl.perf_win_select_all = false;
                    }
                    if isl.perf_win_buf.len() < 3 {
                        isl.perf_win_buf.push(ch);
                    }
                    state.schedule_redraw(idx, qh);
                    return;
                }
                match key {
                    14 | 111 => {
                        let isl = &mut state.surfaces[idx].island;
                        if isl.perf_win_select_all {
                            isl.perf_win_buf.clear();
                            isl.perf_win_select_all = false;
                        } else {
                            isl.perf_win_buf.pop();
                        }
                        state.schedule_redraw(idx, qh);
                    }
                    28 | 96 => {
                        state.finish_perf_win_edit(true);
                        state.schedule_redraw(idx, qh);
                    }
                    1 => {
                        state.finish_perf_win_edit(false);
                        state.schedule_redraw(idx, qh);
                    }
                    103 | 106 | 13 | 78 => {
                        let cur = state.surfaces[idx]
                            .island
                            .perf_win_buf
                            .trim()
                            .parse::<i32>()
                            .unwrap_or(state.config.appearance.perf_graph_secs as i32);
                        let next = (cur + 10).clamp(10, 600) as u16;
                        state.config.appearance.perf_graph_secs = next;
                        state.save_config_silent();
                        let isl = &mut state.surfaces[idx].island;
                        isl.perf_win_buf = next.to_string();
                        isl.perf_win_select_all = false;
                        state.schedule_redraw(idx, qh);
                    }
                    108 | 105 | 12 | 74 => {
                        let cur = state.surfaces[idx]
                            .island
                            .perf_win_buf
                            .trim()
                            .parse::<i32>()
                            .unwrap_or(state.config.appearance.perf_graph_secs as i32);
                        let next = (cur - 10).clamp(10, 600) as u16;
                        state.config.appearance.perf_graph_secs = next;
                        state.save_config_silent();
                        let isl = &mut state.surfaces[idx].island;
                        isl.perf_win_buf = next.to_string();
                        isl.perf_win_select_all = false;
                        state.schedule_redraw(idx, qh);
                    }
                    _ => {}
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                if state.finish_perf_win_edit(true) {
                    state.schedule_all_redraws(qh);
                }
            }
            _ => {}
        }
    }
}

impl ShmHandler for AppState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(AppState);
delegate_output!(AppState);
delegate_seat!(AppState);
delegate_pointer!(AppState);
delegate_shm!(AppState);
delegate_layer!(AppState);
delegate_registry!(AppState);

impl ProvidesRegistryState for AppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}
