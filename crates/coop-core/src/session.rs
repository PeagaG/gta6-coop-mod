//! Maquina de estados completa da sessao Co-op v1.2.0 na main thread:
//! - Menu Visual In-Game (`F5`: Criar Sala / Entrar na Sala / Dupla / Mundo / Assaltos)
//! - Transicao Cinematografica no Ceu (Zoom Out -> Voo nas Nuvens -> Sincronia -> Zoom In)
//! - Ponte de Script Thread 1.0.2.1: andar/correr, agachar, pular, armas reais, mirar andando
//! - Voz real & Xingamentos (`PgUp`/`PgDn`/F5) com resposta automatica de NPCs
//! - Anti-Slow-Motion (`time_scale_max_mode=1`) + Revive (`F11`) + Swap (`Ctrl+F11`) + Carona (`F12`)

use crate::config::{CoopConfig, RolePref, log_core};
use crate::engine::{GameEngine, LocalSnapshot, LocoState, dist_sq};
use crate::heist::{HeistKind, HeistManager};
use crate::net::{NetClient, NetIn, NetOut, PublicRoom, fetch_public_rooms_async};
use crate::overlay::{HudSnapshot, OverlayUi, RoomEntryUi, UiAction};
use crate::script_bridge::{self, PuppetOrder};
use crate::sky_cam::SkyTransition;
use coop_proto::glide::Glide;
use coop_proto::tracker::{EntityTracker, SlotChange};
use coop_proto::{
    CoopEvent, EntitySnap, PlayerState, Protag, Roster, eflags, ekind, pflags, room_key_from_code,
    speech_cat,
};
use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const VK_CONTROL: i32 = 0x11;
const VK_PRIOR: i32 = 0x21; // PageUp: Xingar / Insultar (NPC responde!)
const VK_NEXT: i32 = 0x22; // PageDown: Cumprimentar / Falar (NPC responde!)
const VK_END: i32 = 0x23;
const VK_E: i32 = 0x45; // E: Pegar bolsa/espolio/joia sincronizada no chao
const VK_F11: i32 = 0x7A;
const VK_F12: i32 = 0x7B;

const ITEM_BAG_OF_CASH: u32 = 0x0c46_4432;
const ITEM_JEWELRY: u32 = 0x961e_de90;
const OBJECT_SCAN_INTERVAL: Duration = Duration::from_millis(200);

const PLAYER_SEND_INTERVAL: Duration = Duration::from_millis(50); // 20 Hz
const ENTITY_SEND_INTERVAL: Duration = Duration::from_millis(166); // 6 Hz
const HUD_PUSH_INTERVAL: Duration = Duration::from_millis(100); // 10 Hz
const HOST_SILENCE_TIMEOUT: Duration = Duration::from_secs(4);
const SPAWN_COOLDOWN: Duration = Duration::from_millis(150);
const REVIVE_BLEEDOUT: Duration = Duration::from_secs(180);
const TRAP_HEALTH: f32 = 10_000.0;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(vkey: i32) -> i16;
}

fn is_key_down(vk: i32) -> bool {
    // SAFETY: leitura de estado de tecla Win32.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn key_pressed(vk: i32, prev: &mut bool) -> bool {
    let now = is_key_down(vk);
    let edge = now && !*prev;
    *prev = now;
    edge
}

struct RemotePeer {
    last_state: PlayerState,
    glide: Glide,
    ped_ptr: usize,
    veh_ptr: usize,
    script_handle: [u64; 2],
    equipped_weapon: u32,
    applied_outfit: u32,
    applied_duffel: bool,
    jump_seq: u32,
    prev_jumping: bool,
    loco: Option<LocoState>,
    last_seen: Instant,
}

struct OwnedDrop {
    ptr: usize,
    last_pos: [f32; 3],
}

struct RemoteDrop {
    ptr: usize,
    model_hash64: u64,
    item_hash: u32,
    cash_value: u32,
    pos: [f32; 3],
    heading: f32,
    spawn_requested: bool,
    attach_tries: u8,
}

struct ReplicatedNpc {
    ped_ptr: usize,
    glide: Glide,
    last_snap: EntitySnap,
    equipped_weapon: u32,
    trap_armed: bool,
    loco: Option<LocoState>,
}

pub struct CoopSession {
    cfg: CoopConfig,
    engine: GameEngine,
    net: Option<NetClient>,
    ui: Option<OverlayUi>,
    heist: HeistManager,
    roster: Option<Roster>,
    active: bool,
    show_hud: bool,
    seq: u32,
    ent_seq: u32,
    last_player_send: Instant,
    last_entity_send: Instant,
    last_hud_push: Instant,
    last_spawn_at: Instant,
    last_host_heard: Option<Instant>,
    applied_join_setup: bool,
    peers: HashMap<u8, RemotePeer>,
    tracker: EntityTracker,
    npc_slots: HashMap<usize, ReplicatedNpc>,
    downed_since: Option<Instant>,
    pending_swap_from: Option<(u8, u8, Instant)>,
    sky: Option<SkyTransition>,
    public_rooms: Vec<PublicRoom>,
    rooms_rx: Option<Receiver<Vec<PublicRoom>>>,
    toast: Option<(String, Instant)>,
    f11_prev: bool,
    f12_prev: bool,
    end_prev: bool,
    pgup_prev: bool,
    pgdn_prev: bool,
    e_prev: bool,
    local_has_duffel: bool,
    next_drop_id: u32,
    last_obj_scan: Instant,
    baseline_objects: HashSet<usize>,
    baseline_origin: Option<[f32; 3]>,
    owned_drops: HashMap<u32, OwnedDrop>,
    remote_drops: HashMap<u32, RemoteDrop>,
    was_local_speaking: bool,
    last_speech_sent: Instant,
    pending_speech_reply: Option<(usize, u8, Instant)>,
    last_weather_applied: u32,
    last_wanted_applied: u8,
    shared_slowmo_target: f32,
    prev_local_sample: Option<([f32; 3], Instant)>,
    local_vel: [f32; 3],
}

impl CoopSession {
    pub fn new(game_base: usize, cfg: CoopConfig, rvas: crate::rvas::Rvas) -> Self {
        let active = cfg.enabled;
        let net = if active {
            match NetClient::start(
                cfg.relay_addr.clone(),
                cfg.room_code.clone(),
                cfg.player_name.clone(),
                cfg.public_room_name.clone(),
            ) {
                Ok(n) => {
                    log_core(
                        &cfg.stuff_dir,
                        &format!(
                            "Conectado ao relay {} (sala='{}', nome='{}')",
                            cfg.relay_addr, cfg.room_code, cfg.player_name
                        ),
                    );
                    Some(n)
                }
                Err(e) => {
                    log_core(&cfg.stuff_dir, &format!("Erro ao iniciar rede UDP: {e}"));
                    None
                }
            }
        } else {
            None
        };

        let initial_hud = HudSnapshot {
            active,
            show_hud: true,
            is_host: true,
            online: 1,
            room_max: 4,
            room_code: cfg.room_code.clone(),
            player_name: cfg.player_name.clone(),
            protag_name: "Carregando...".into(),
            anti_slowmo: cfg.anti_slowmo,
            shared_slowmo: cfg.shared_slowmo,
            sync_npcs: cfg.sync_npcs,
            suppress_pop: cfg.suppress_client_population,
            revive_enabled: cfg.revive_enabled,
            toast: Some(("GTA VI Co-op v1.3.0 pronto! Aperte [F5] para Criar ou Entrar em uma Sala.".into(), Instant::now())),
            ..HudSnapshot::default()
        };
        let ui = Some(OverlayUi::start(initial_hud));
        let rooms_rx = Some(fetch_public_rooms_async(&cfg.relay_addr));

        let now = Instant::now();
        Self {
            cfg,
            engine: GameEngine::new(game_base, rvas),
            net,
            ui,
            heist: HeistManager::default(),
            roster: None,
            active,
            show_hud: true,
            seq: 0,
            ent_seq: 0,
            last_player_send: now - PLAYER_SEND_INTERVAL,
            last_entity_send: now - ENTITY_SEND_INTERVAL,
            last_hud_push: now - HUD_PUSH_INTERVAL,
            last_spawn_at: now - SPAWN_COOLDOWN,
            last_host_heard: None,
            applied_join_setup: false,
            peers: HashMap::new(),
            tracker: EntityTracker::default(),
            npc_slots: HashMap::new(),
            downed_since: None,
            pending_swap_from: None,
            sky: None,
            public_rooms: Vec::new(),
            rooms_rx,
            toast: Some(("GTA VI Co-op v1.3.0 carregado! [F5] Salas".into(), now)),
            f11_prev: false,
            f12_prev: false,
            end_prev: false,
            pgup_prev: false,
            pgdn_prev: false,
            e_prev: false,
            local_has_duffel: false,
            next_drop_id: 1,
            last_obj_scan: now - OBJECT_SCAN_INTERVAL,
            baseline_objects: HashSet::new(),
            baseline_origin: None,
            owned_drops: HashMap::new(),
            remote_drops: HashMap::new(),
            was_local_speaking: false,
            last_speech_sent: now - Duration::from_secs(5),
            pending_speech_reply: None,
            last_weather_applied: 0,
            last_wanted_applied: 0,
            shared_slowmo_target: 1.0,
            prev_local_sample: None,
            local_vel: [0.0; 3],
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        log_core(&self.cfg.stuff_dir, &format!("[HUD] {s}"));
        self.toast = Some((s, Instant::now()));
    }

    fn is_host(&self) -> bool {
        match self.cfg.force_role {
            RolePref::Host => true,
            RolePref::Client => false,
            RolePref::Auto => self.roster.as_ref().is_none_or(Roster::is_host),
        }
    }

    fn my_slot(&self) -> u8 {
        self.roster.as_ref().map(|r| r.my_index).unwrap_or(0)
    }

    pub fn tick(&mut self) {
        let now = Instant::now();

        // End alterna Co-op ligado/pausado ao vivo
        if key_pressed(VK_END, &mut self.end_prev) {
            self.toggle_coop();
        }

        let local_opt = if !self.engine.is_paused() {
            self.engine.read_local_snapshot()
        } else {
            None
        };

        // Processa lista de salas recebida em segundo plano (GET /salas)
        if let Some(rx) = &self.rooms_rx
            && let Ok(list) = rx.try_recv()
        {
            self.public_rooms = list;
            self.rooms_rx = None;
        }

        // Processa acoes clicadas no Menu Visual (F5)
        self.drain_ui_actions(now, local_opt.as_ref());

        // Atualiza HUD Overlay a 10 Hz
        if now.duration_since(self.last_hud_push) >= HUD_PUSH_INTERVAL {
            self.last_hud_push = now;
            self.push_hud_snapshot(local_opt.as_ref());
        }

        if !self.active || self.engine.is_paused() {
            return;
        }
        let Some(local) = local_opt else {
            return;
        };

        // Estima velocidade instantanea real do jogador local (suavizada) para rede e Bot Parceiro
        if let Some((prev_p, prev_t)) = self.prev_local_sample {
            let dt = now.duration_since(prev_t).as_secs_f32();
            if dt >= 0.04 {
                let raw_v = [
                    (local.pos[0] - prev_p[0]) / dt,
                    (local.pos[1] - prev_p[1]) / dt,
                    (local.pos[2] - prev_p[2]) / dt,
                ];
                let spd = raw_v[0].hypot(raw_v[1]);
                if spd < 60.0 {
                    for (dst, &src) in self.local_vel.iter_mut().zip(raw_v.iter()) {
                        *dst = *dst * 0.45 + src * 0.55;
                    }
                } else {
                    self.local_vel = [0.0; 3];
                }
                self.prev_local_sample = Some((local.pos, now));
            }
        } else {
            self.prev_local_sample = Some((local.pos, now));
        }

        // 1. Anti-Slow-Motion (roda de armas LB, radio, Foco -> tempo real 1.0x)
        if self.cfg.anti_slowmo && !self.cfg.shared_slowmo {
            self.engine.enforce_realtime_clock();
        } else if self.cfg.shared_slowmo && self.shared_slowmo_target < 0.98 {
            self.engine.apply_shared_timescale(self.shared_slowmo_target);
        }

        // 2. Drenar mensagens da rede UDP
        self.drain_network(now, &local);

        // 3. Cliente no Save do Host: 2o protagonista + supressao local
        if !self.is_host() {
            self.handle_client_join_setup(&local);
            if local.in_mission {
                self.engine.clear_local_mission_if_needed();
            }
            let host_alive = self
                .last_host_heard
                .is_some_and(|t| now.duration_since(t) < HOST_SILENCE_TIMEOUT);
            self.engine
                .set_local_population_suppressed(self.cfg.suppress_client_population && host_alive);
            if !host_alive && !self.npc_slots.is_empty() {
                self.cleanup_replicated_entities();
            }
        } else {
            self.engine.set_local_population_suppressed(false);
            // Atualiza maquina de Assaltos Co-op no Host
            if let Some(ev) = self.heist.tick_host(&self.engine, &local)
                && let Some(net) = &self.net
            {
                let _ = net.tx.send(NetOut::Event(ev));
            }
        }

        // 4. Sistema de Revive
        self.step_revive(now, &local);

        // 5. Atalhos rapidos de teclado, deteccao automatica de fala e bolsas/espolios no chao
        self.step_hotkeys(now, &local);
        self.step_speech_sync(now, &local);
        self.step_world_drops(now, &local);

        // 6. Animacao Cinematografica no Ceu ao entrar em uma sala (Zoom Out -> Voo -> Zoom In)
        if let Some(sky) = &mut self.sky {
            let host_pos = self.peers.get(&0).map(|p| p.last_state.pos);
            let done = sky.tick(now, host_pos, self.applied_join_setup);
            if done {
                let label = sky.room_label.clone();
                let synced = sky.world_synced;
                self.sky = None;
                if synced {
                    self.set_toast(format!("Bem-vindo a sala [{label}]! Tudo sincronizado."));
                } else {
                    self.set_toast(format!(
                        "Sala [{label}] conectada (aguardando o Host entrar ou enviar sinal)."
                    ));
                }
            }
        }

        // 7. Enviar estado local a 20 Hz (incluindo outfit_hash, arma e mira reais!)
        if now.duration_since(self.last_player_send) >= PLAYER_SEND_INTERVAL {
            self.last_player_send = now;
            self.send_local_state(&local);
        }

        // 8. Host varre ate 24 NPCs/Policia a 6 Hz
        let has_peers = !self.peers.is_empty();
        if self.is_host()
            && self.cfg.sync_npcs
            && has_peers
            && now.duration_since(self.last_entity_send) >= ENTITY_SEND_INTERVAL
        {
            self.last_entity_send = now;
            let mut exclude = vec![local.ped_ptr, local.veh_ptr];
            for p in self.peers.values() {
                if p.ped_ptr != 0 {
                    exclude.push(p.ped_ptr);
                }
                if p.veh_ptr != 0 {
                    exclude.push(p.veh_ptr);
                }
            }
            let items = self.engine.scan_host_entities(
                local.pos,
                self.cfg.npc_radius,
                self.cfg.max_npcs,
                &exclude,
            );
            self.ent_seq = self.ent_seq.wrapping_add(1);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Entities {
                    seq: self.ent_seq,
                    items,
                });
            }
        }

        // 9. Atualizar puppets dos amigos e NPCs replicados com locomocao real (sem deslizar!)
        self.step_remote_peers(now, local.ped_ptr);
        self.step_replicated_npcs(now, local.ped_ptr);
    }

    fn toggle_coop(&mut self) {
        self.active = !self.active;
        if self.active {
            self.set_toast("Co-op ATIVADO!");
        } else {
            self.leave_room_solo();
        }
    }

    fn clear_all_remote_entities(&mut self) {
        self.cleanup_replicated_entities();
        for (_, peer) in self.peers.drain() {
            if peer.ped_ptr != 0 {
                script_bridge::remove_puppet(peer.ped_ptr);
                self.engine.destroy_ped(peer.ped_ptr);
            }
            if peer.veh_ptr != 0 {
                self.engine.destroy_vehicle(peer.veh_ptr);
            }
        }
        for (_, drop) in self.remote_drops.drain() {
            if drop.ptr != 0 {
                self.engine.destroy_object(drop.ptr);
            }
        }
        self.owned_drops.clear();
        self.roster = None;
        self.last_host_heard = None;
        self.applied_join_setup = false;
    }

    fn upload_host_save_bg(&self, local: Option<&LocalSnapshot>) {
        let room = self.cfg.room_code.clone();
        let name = self.cfg.player_name.clone();
        let protag = local
            .map(|l| match l.protag {
                Protag::Lucia => "lucia",
                _ => "jason",
            })
            .unwrap_or("jason")
            .to_string();
        let _ = std::thread::Builder::new()
            .name("coop-save-upload".into())
            .spawn(move || {
                let _ = Command::new("powershell")
                    .args([
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        r"D:\Games\gta6-coop-mod\scripts\Hospedar-Coop.ps1",
                        "-PlayerName",
                        &name,
                        "-RoomCode",
                        &room,
                        "-HostProtag",
                        &protag,
                        "-NoLaunch",
                    ])
                    .status();
            });
    }

    fn create_host_room(&mut self, local: Option<&LocalSnapshot>) {
        SkyTransition::cancel();
        self.sky = None;
        self.clear_all_remote_entities();
        self.engine.set_local_population_suppressed(false);
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.cfg.force_role = RolePref::Host;
        let pub_name = format!("{} [{}]", self.cfg.player_name, self.cfg.room_code);
        self.cfg.public_room_name = pub_name.clone();
        match NetClient::start(
            self.cfg.relay_addr.clone(),
            self.cfg.room_code.clone(),
            self.cfg.player_name.clone(),
            pub_name,
        ) {
            Ok(n) => {
                self.net = Some(n);
                self.active = true;
                self.upload_host_save_bg(local);
                self.rooms_rx = Some(fetch_public_rooms_async(&self.cfg.relay_addr));
                self.set_toast(format!(
                    "Sala '{}' CRIADA (HOST)! Seu amigo ja pode entrar pelo [F5].",
                    self.cfg.room_code
                ));
            }
            Err(e) => {
                self.set_toast(format!("Erro ao criar sala: {e}"));
            }
        }
    }

    fn join_room_with_sky(
        &mut self,
        now: Instant,
        local: Option<&LocalSnapshot>,
        room_key: u64,
        room_label: String,
    ) {
        self.clear_all_remote_entities();
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.cfg.force_role = RolePref::Client;
        self.cfg.room_code = room_label.clone();
        match NetClient::start_with_key(
            self.cfg.relay_addr.clone(),
            room_key,
            self.cfg.player_name.clone(),
            String::new(),
        ) {
            Ok(n) => {
                self.net = Some(n);
                self.active = true;
                if let Some(l) = local {
                    self.sky = Some(SkyTransition::start(l.pos, room_label.clone(), now));
                }
                self.set_toast(format!("Entrando em [{room_label}]... subindo ao ceu!"));
            }
            Err(e) => {
                self.set_toast(format!("Erro ao entrar na sala: {e}"));
            }
        }
    }

    fn leave_room_solo(&mut self) {
        SkyTransition::cancel();
        self.sky = None;
        self.active = false;
        self.engine.set_local_population_suppressed(false);
        self.clear_all_remote_entities();
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.set_toast("Saiu da sala — Modo Solo ativo.");
    }

    fn drain_ui_actions(&mut self, now: Instant, local: Option<&LocalSnapshot>) {
        let mut actions = Vec::new();
        if let Some(ui) = &self.ui {
            for _ in 0..16 {
                match ui.rx.try_recv() {
                    Ok(a) => actions.push(a),
                    Err(_) => break,
                }
            }
        }
        for act in actions {
            match act {
                UiAction::CreateHostRoom => self.create_host_room(local),
                UiAction::JoinConfiguredRoom => {
                    let key = room_key_from_code(&self.cfg.room_code);
                    let label = self.cfg.room_code.clone();
                    self.join_room_with_sky(now, local, key, label);
                }
                UiAction::JoinPublicRoom(key) => {
                    let label = self
                        .public_rooms
                        .iter()
                        .find(|r| r.room_key == key)
                        .map(|r| r.name.clone())
                        .unwrap_or_else(|| format!("{key:016x}"));
                    self.join_room_with_sky(now, local, key, label);
                }
                UiAction::RefreshRooms => {
                    self.rooms_rx = Some(fetch_public_rooms_async(&self.cfg.relay_addr));
                    self.set_toast("Buscando salas abertas na VPS...");
                }
                UiAction::LeaveRoomSolo => self.leave_room_solo(),
                UiAction::ToggleHud => {
                    self.show_hud = !self.show_hud;
                }
                UiAction::UploadHostSaveNow => {
                    self.upload_host_save_bg(local);
                    self.set_toast("Publicando seu Save atual na VPS em segundo plano...");
                }
                UiAction::RequestSwapProtag => {
                    if let Some(l) = local {
                        self.send_swap_request(l);
                    }
                }
                UiAction::AcceptSwapOrRevive => {
                    if let Some(l) = local {
                        self.try_accept_swap_or_revive(now, l);
                    }
                }
                UiAction::BoardOrTpPartner => {
                    if let Some(l) = local {
                        self.try_board_or_tp_partner(l);
                    }
                }
                UiAction::ToggleRevive => {
                    self.cfg.revive_enabled = !self.cfg.revive_enabled;
                    self.set_toast(format!(
                        "Sistema de Revive: {}",
                        if self.cfg.revive_enabled { "ON" } else { "OFF" }
                    ));
                }
                UiAction::LocalSwitchProtag => {
                    if let Some(l) = local {
                        let next = l.protag.partner();
                        if self.engine.try_switch_protag(next) {
                            self.set_toast(format!("Personagem trocado para {next:?}!"));
                        } else {
                            self.set_toast(format!("Carregando modelo {next:?}... tente novamente em 2s."));
                        }
                    }
                }
                UiAction::ToggleAntiSlowMo => {
                    self.cfg.anti_slowmo = !self.cfg.anti_slowmo;
                    self.set_toast(format!(
                        "Anti-Slow-Mo (Roda Armas/Foco): {}",
                        if self.cfg.anti_slowmo { "ON (1.0x)" } else { "OFF" }
                    ));
                }
                UiAction::ToggleSharedSlowMo => {
                    self.cfg.shared_slowmo = !self.cfg.shared_slowmo;
                    if let Some(net) = &self.net {
                        let _ = net.tx.send(NetOut::Event(CoopEvent::SlowMoRule {
                            shared: self.cfg.shared_slowmo,
                            target_scale: 1.0,
                        }));
                    }
                    self.set_toast(format!(
                        "Slow-Motion Compartilhado: {}",
                        if self.cfg.shared_slowmo { "ON" } else { "OFF" }
                    ));
                }
                UiAction::ToggleSyncNpcs => {
                    self.cfg.sync_npcs = !self.cfg.sync_npcs;
                    if !self.cfg.sync_npcs {
                        self.cleanup_replicated_entities();
                    }
                    self.set_toast(format!(
                        "Sync de NPCs & Policia: {}",
                        if self.cfg.sync_npcs { "ON" } else { "OFF" }
                    ));
                }
                UiAction::ToggleSuppressPop => {
                    self.cfg.suppress_client_population = !self.cfg.suppress_client_population;
                    if !self.cfg.suppress_client_population {
                        self.engine.set_local_population_suppressed(false);
                    }
                    self.set_toast(format!(
                        "Suprimir Populacao Cliente: {}",
                        if self.cfg.suppress_client_population { "ON" } else { "OFF" }
                    ));
                }
                UiAction::SetWanted(stars) => {
                    if let Some(l) = local {
                        self.engine.set_wanted_level(l.ped_ptr, stars);
                        if !self.is_host()
                            && let Some(net) = &self.net
                        {
                            let _ = net.tx.send(NetOut::Event(CoopEvent::CrimeReport {
                                sender_slot: self.my_slot(),
                                min_wanted: stars,
                                pos: l.pos,
                            }));
                        }
                        self.set_toast(format!("Nivel de procurado definido para {stars}*!"));
                    }
                }
                UiAction::StartHeist(kind_u8) => {
                    if let Some(l) = local {
                        let k = HeistKind::from_u8(kind_u8);
                        let ev = self.heist.start_host(k, &mut self.engine, l);
                        if let Some(net) = &self.net {
                            let _ = net.tx.send(NetOut::Event(ev));
                        }
                        self.set_toast(format!("{} iniciado!", k.title()));
                    }
                }
                UiAction::CancelHeist => {
                    self.heist.cancel(&self.engine);
                    if let Some(net) = &self.net {
                        let _ = net.tx.send(NetOut::Event(self.heist.to_event()));
                    }
                    self.set_toast("Assalto Co-op cancelado.");
                }
                UiAction::Speak(cat) => {
                    if let Some(l) = local {
                        self.trigger_local_speech(now, l, cat);
                    }
                }
                UiAction::ToggleDuffelBag => {
                    if let Some(l) = local {
                        self.local_has_duffel = !self.local_has_duffel;
                        let _ = self.engine.set_ped_duffel_bag(l.ped_ptr, self.local_has_duffel);
                        self.set_toast(format!(
                            "Bolsa de Assalto nas costas: {}",
                            if self.local_has_duffel { "EQUIPADA" } else { "REMOVIDA" }
                        ));
                    }
                }
                UiAction::DropCashBag => {
                    if let Some(l) = local {
                        self.drop_shared_loot(l, ITEM_BAG_OF_CASH, 5000, "Bolsa de Dinheiro ($5.000)");
                    }
                }
                UiAction::DropJewelryLoot => {
                    if let Some(l) = local {
                        self.drop_shared_loot(l, ITEM_JEWELRY, 2500, "Espolio de Joias/Ouro ($2.500)");
                    }
                }
            }
        }
    }

    fn push_hud_snapshot(&self, local: Option<&LocalSnapshot>) {
        let Some(ui) = &self.ui else { return };
        let Ok(mut st) = ui.state.try_lock() else { return };
        st.active = self.active;
        st.show_hud = self.show_hud;
        st.is_host = self.is_host();
        st.online = self.roster.as_ref().map(|r| r.online).unwrap_or(1);
        st.room_max = self.roster.as_ref().map(|r| r.room_max).unwrap_or(4);
        st.room_code = self.cfg.room_code.clone();
        st.player_name = self.cfg.player_name.clone();
        st.protag_name = match local.map(|l| l.protag) {
            Some(Protag::Jason) => "Jason".into(),
            Some(Protag::Lucia) => "Lucia".into(),
            Some(Protag::Custom) => "Custom".into(),
            None => "Loading".into(),
        };
        st.wanted = local.map(|l| l.wanted).unwrap_or(0);
        st.anti_slowmo = self.cfg.anti_slowmo;
        st.shared_slowmo = self.cfg.shared_slowmo;
        st.sync_npcs = self.cfg.sync_npcs;
        st.suppress_pop = self.cfg.suppress_client_population;
        st.revive_enabled = self.cfg.revive_enabled;
        st.has_duffel = self.local_has_duffel;
        st.npc_count = self.npc_slots.len();
        st.public_rooms = self
            .public_rooms
            .iter()
            .map(|r| RoomEntryUi {
                label: if r.has_save {
                    format!("{} (Host: {} +Save)", r.name, r.host)
                } else {
                    format!("{} (Host: {})", r.name, r.host)
                },
                room_key: r.room_key,
                badge: format!("[{}/{}]", r.online, r.max),
            })
            .collect();
        st.sky_banner = self.sky.as_ref().map(SkyTransition::banner_text);
        st.pickup_prompt = local.and_then(|l| self.nearest_pickup_prompt(l.pos));
        st.downed_secs_left = self.downed_since.map(|t| {
            REVIVE_BLEEDOUT
                .saturating_sub(t.elapsed())
                .as_secs()
        });
        st.swap_prompt = self.pending_swap_from.and_then(|(_, want, at)| {
            if at.elapsed() < Duration::from_secs(15) {
                let p = Protag::from_u8(want);
                Some(format!("Parceiro quer ir de {p:?}! Pressione [F11] para trocar"))
            } else {
                None
            }
        });
        st.heist_banner = local.and_then(|l| self.heist.hud_banner(l.pos));
        st.toast = self.toast.clone();
    }

    fn send_swap_request(&mut self, local: &LocalSnapshot) {
        let want = local.protag.partner();
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::SwapProtagReq {
                sender_slot: self.my_slot(),
                want_protag: want as u8,
            }));
            self.set_toast(format!("Pedido de troca enviado -> {want:?}!"));
        }
    }

    fn try_accept_swap_or_revive(&mut self, now: Instant, local: &LocalSnapshot) {
        if let Some((from_slot, want_u8, at)) = self.pending_swap_from.take()
            && now.duration_since(at) < Duration::from_secs(15)
        {
            let my_new = Protag::from_u8(want_u8).partner();
            let ok = self.engine.try_switch_protag(my_new);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::SwapProtagAck {
                    sender_slot: self.my_slot(),
                    accepted: ok,
                    new_host_protag: if self.is_host() { my_new as u8 } else { want_u8 },
                }));
            }
            self.set_toast(format!("Troca aceita (slot {from_slot}): voce agora e {my_new:?}!"));
            return;
        }

        for (&slot, peer) in &self.peers {
            if (peer.last_state.flags & pflags::DOWNED) != 0
                && dist_sq(local.pos, peer.last_state.pos) <= 16.0
            {
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::Revive {
                        sender_slot: self.my_slot(),
                        target_slot: slot,
                    }));
                    self.set_toast("Parceiro reanimado!");
                }
                break;
            }
        }
    }

    fn try_board_or_tp_partner(&mut self, local: &LocalSnapshot) {
        if let Some((&slot, peer)) = self.peers.iter().next() {
            if peer.veh_ptr != 0 && self.engine.is_vehicle_live(peer.veh_ptr) {
                self.engine.warp_ped_into_vehicle(local.ped_ptr, peer.veh_ptr, 0);
                self.set_toast(format!("Entrou de carona com slot {slot}!"));
            } else {
                let target = [
                    peer.last_state.pos[0] + 2.0,
                    peer.last_state.pos[1],
                    peer.last_state.pos[2] + 0.3,
                ];
                self.engine
                    .move_ped(local.ped_ptr, target, [0.0; 3], peer.last_state.heading, true);
                self.set_toast(format!("Teleportado ate o parceiro (slot {slot})!"));
            }
        } else {
            self.set_toast("Nenhum parceiro conectado na sala ainda.");
        }
    }

    fn drain_network(&mut self, now: Instant, local: &LocalSnapshot) {
        let mut incoming = Vec::new();
        if let Some(net) = &self.net {
            for _ in 0..64 {
                match net.rx.try_recv() {
                    Ok(msg) => incoming.push(msg),
                    Err(_) => break,
                }
            }
        }

        for msg in incoming {
            match msg {
                NetIn::Roster(r) => {
                    let prev_online = self.roster.as_ref().map(|x| x.online).unwrap_or(0);
                    if r.online != prev_online {
                        self.set_toast(format!(
                            "Sala [{}/{}] ({})",
                            r.online,
                            r.room_max,
                            if r.is_host() { "HOST" } else { "CLIENTE" }
                        ));
                    }
                    self.roster = Some(r);
                }
                NetIn::Player(ps) => {
                    if ps.slot == self.my_slot() {
                        continue;
                    }
                    let from_host = (ps.flags & pflags::IS_HOST) != 0 || ps.slot == 0;
                    if from_host {
                        self.last_host_heard = Some(now);
                        if !self.is_host() {
                            self.apply_host_world_state(&ps, local);
                        }
                    } else if self.is_host() && ps.wanted > local.wanted {
                        self.engine.set_wanted_level(local.ped_ptr, ps.wanted);
                    }

                    self.peers
                        .entry(ps.slot)
                        .and_modify(|p| {
                            p.last_state = ps;
                            p.glide.push_packet(ps.pos, ps.heading, now);
                            p.last_seen = now;
                        })
                        .or_insert_with(|| RemotePeer {
                            last_state: ps,
                            glide: Glide::new(ps.pos, ps.heading, now),
                            ped_ptr: 0,
                            veh_ptr: 0,
                            script_handle: [0, 0],
                            equipped_weapon: 0,
                            applied_outfit: 0,
                            applied_duffel: false,
                            jump_seq: 0,
                            prev_jumping: false,
                            loco: None,
                            last_seen: now,
                        });
                }
                NetIn::Entities { items, .. } => {
                    if !self.is_host() && self.cfg.sync_npcs {
                        self.last_host_heard = Some(now);
                        self.apply_host_entities(now, &items);
                    }
                }
                NetIn::Event(ev) => self.handle_event(now, local, ev),
            }
        }
    }

    fn apply_host_world_state(&mut self, host: &PlayerState, local: &LocalSnapshot) {
        let host_m = host.clock_hour as i32 * 60 + host.clock_min as i32;
        let local_m = local.clock_hour as i32 * 60 + local.clock_min as i32;
        if (host_m - local_m).abs() > 5 {
            self.engine.set_clock(host.clock_hour, host.clock_min);
        }
        if host.weather_hash != 0 && host.weather_hash != self.last_weather_applied {
            self.last_weather_applied = host.weather_hash;
            self.engine.set_weather(host.weather_hash);
        }
        if host.wanted != self.last_wanted_applied && host.wanted != local.wanted {
            self.last_wanted_applied = host.wanted;
            self.engine.set_wanted_level(local.ped_ptr, host.wanted);
        }
    }

    fn handle_client_join_setup(&mut self, local: &LocalSnapshot) {
        if self.applied_join_setup {
            return;
        }
        let Some(host_state) = self.peers.get(&0).map(|p| p.last_state) else {
            return;
        };
        let host_protag = Protag::from_u8(host_state.protag);
        let desired = self.cfg.target_protag.unwrap_or_else(|| host_protag.partner());

        if local.protag != desired {
            if self.engine.try_switch_protag(desired) {
                self.set_toast(format!("Entrou no mundo do Host como {desired:?}!"));
            } else {
                return;
            }
        }

        let host_pos = host_state.pos;
        if dist_sq(local.pos, host_pos) > 15.0 * 15.0 {
            let spawn_pos = [host_pos[0] + 2.5, host_pos[1], host_pos[2] + 0.3];
            let ped = self.engine.local_player_ped();
            self.engine
                .move_ped(ped, spawn_pos, [0.0; 3], host_state.heading, true);
        }
        self.applied_join_setup = true;
    }

    fn step_revive(&mut self, now: Instant, local: &LocalSnapshot) {
        if !self.cfg.revive_enabled || self.peers.is_empty() {
            if self.downed_since.take().is_some() {
                self.engine.set_damage_proof(local.ped_ptr, false);
            }
            return;
        }

        let frac = if local.max_hp > 1.0 {
            local.hp / local.max_hp
        } else {
            1.0
        };

        if let Some(since) = self.downed_since {
            let all_down = self
                .peers
                .values()
                .all(|p| (p.last_state.flags & (pflags::DOWNED | pflags::DEAD)) != 0);
            if all_down || now.duration_since(since) >= REVIVE_BLEEDOUT {
                self.downed_since = None;
                self.engine.set_damage_proof(local.ped_ptr, false);
                self.engine.set_ped_health(local.ped_ptr, 0.0);
            } else {
                self.engine.set_damage_proof(local.ped_ptr, true);
                self.engine
                    .set_ped_health(local.ped_ptr, (local.max_hp * 0.10).max(10.0));
            }
        } else if frac <= 0.15 && local.hp > 0.0 {
            self.downed_since = Some(now);
            self.engine.set_damage_proof(local.ped_ptr, true);
            self.engine
                .set_ped_health(local.ped_ptr, (local.max_hp * 0.10).max(10.0));
            self.set_toast("VOCE CAIU! Aguardando parceiro reanimar [F11]!");
        }
    }

    fn step_hotkeys(&mut self, now: Instant, local: &LocalSnapshot) {
        if key_pressed(VK_PRIOR, &mut self.pgup_prev) {
            self.trigger_local_speech(now, local, speech_cat::INSULT);
        }
        if key_pressed(VK_NEXT, &mut self.pgdn_prev) {
            self.trigger_local_speech(now, local, speech_cat::GREET);
        }
        if key_pressed(VK_F11, &mut self.f11_prev) {
            if is_key_down(VK_CONTROL) {
                self.send_swap_request(local);
            } else {
                self.try_accept_swap_or_revive(now, local);
            }
        }
        if key_pressed(VK_F12, &mut self.f12_prev) {
            self.try_board_or_tp_partner(local);
        }
    }

    /// Faz o personagem falar/xingar com voz real, envia pela rede e agenda resposta do NPC ou Parceiro!
    fn trigger_local_speech(&mut self, now: Instant, local: &LocalSnapshot, category: u8) {
        let ok = self.engine.play_ped_speech(local.ped_ptr, category);
        self.last_speech_sent = now;
        self.was_local_speaking = true;
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::Speech {
                sender_slot: self.my_slot(),
                category,
                pos: local.pos,
            }));
        }
        // Escolhe resposta natural do NPC mais proximo (ou do Bot Parceiro se nao houver NPC!)
        let reply_cat = match category {
            speech_cat::INSULT | speech_cat::CURSE => speech_cat::CURSE,
            speech_cat::TAUNT => speech_cat::INSULT,
            speech_cat::GREET | speech_cat::FRIENDLY => speech_cat::GREET,
            speech_cat::CHEER => speech_cat::CHEER,
            _ => speech_cat::SHOCKED,
        };
        let mut exclude = vec![local.ped_ptr];
        for p in self.peers.values() {
            if p.ped_ptr != 0 {
                exclude.push(p.ped_ptr);
            }
        }
        if let Some(npc) = self.engine.find_nearest_npc_around(local.pos, 12.0, &exclude) {
            self.pending_speech_reply = Some((npc, reply_cat, now + Duration::from_millis(900)));
        }
        let label = match category {
            speech_cat::INSULT => "Xingou / Insultou!",
            speech_cat::TAUNT => "Provocou!",
            speech_cat::GREET => "Cumprimentou!",
            speech_cat::CHEER => "Comemorou!",
            _ => "Falou!",
        };
        if ok {
            self.set_toast(format!("[Voz] {label}"));
        }
    }

    /// Detecta falas naturais disparadas pelo proprio jogo (ex.: interacao com NPCs) e sincroniza pela rede,
    /// alem de disparar respostas de voz agendadas de NPCs/Parceiro.
    fn step_speech_sync(&mut self, now: Instant, local: &LocalSnapshot) {
        if let Some((npc, reply_cat, fire_at)) = self.pending_speech_reply
            && now >= fire_at
        {
            self.pending_speech_reply = None;
            if self.engine.is_ped_live(npc) {
                let _ = self.engine.play_ped_speech(npc, reply_cat);
            }
        }

        let speaking = self.engine.is_ped_speaking(local.ped_ptr);
        if speaking
            && !self.was_local_speaking
            && now.duration_since(self.last_speech_sent) >= Duration::from_millis(2500)
        {
            self.last_speech_sent = now;
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::Speech {
                    sender_slot: self.my_slot(),
                    category: speech_cat::TAUNT,
                    pos: local.pos,
                }));
            }
        }
        self.was_local_speaking = speaking;
    }

    fn alloc_drop_id(&mut self) -> u32 {
        let id = ((self.my_slot() as u32) << 24) | (self.next_drop_id & 0x00FF_FFFF);
        self.next_drop_id = self.next_drop_id.wrapping_add(1).max(1);
        id
    }

    fn nearest_pickup_prompt(&self, pos: [f32; 3]) -> Option<String> {
        let mut best: Option<(&RemoteDrop, f32)> = None;
        for d in self.remote_drops.values() {
            let d2 = dist_sq(pos, d.pos);
            if d2 <= 2.8 * 2.8 && best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((d, d2));
            }
        }
        best.map(|(d, _)| {
            let kind = match d.item_hash {
                ITEM_BAG_OF_CASH => "Bolsa de Dinheiro",
                ITEM_JEWELRY => "Espolio de Joias/Ouro",
                _ => "Objeto / Espolio do Parceiro",
            };
            if d.cash_value > 0 {
                format!("[E] Pegar {kind} (+${})", d.cash_value)
            } else {
                format!("[E] Pegar {kind}")
            }
        })
    }

    /// Joga manualmente uma bolsa de dinheiro ou espolio de joias na frente do jogador
    /// para dividir o lucro com o parceiro (aparece no chao dele e pode ser coletado com [E]).
    fn drop_shared_loot(
        &mut self,
        local: &LocalSnapshot,
        item_hash: u32,
        cash_value: u32,
        label: &str,
    ) {
        let (s, c) = local.heading.sin_cos();
        let drop_pos = [
            local.pos[0] - s * 1.3,
            local.pos[1] + c * 1.3,
            local.pos[2] - 0.35,
        ];
        let drop_id = self.alloc_drop_id();
        // Usa o primeiro modelo de objeto pequeno/bolsa disponivel perto, se existir, ou 0 (marcador HUD + pickup [E])
        let model_hash64 = self
            .engine
            .scan_objects_near(local.pos, 8.0)
            .into_iter()
            .find(|(ptr, _, _, _)| !self.remote_drops.values().any(|r| r.ptr == *ptr))
            .map(|(_, m, _, _)| m)
            .unwrap_or(0);
        if model_hash64 != 0 {
            let _ = self.engine.spawn_object_direct(model_hash64, drop_pos, true);
        }
        self.owned_drops.insert(
            drop_id,
            OwnedDrop {
                ptr: 0,
                last_pos: drop_pos,
            },
        );
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectDrop {
                sender_slot: self.my_slot(),
                drop_id,
                model_hash64,
                item_hash,
                cash_value,
                pos: drop_pos,
                heading: local.heading,
            }));
        }
        self.set_toast(format!("{label} jogado no chao! Seu amigo ja pode pegar com [E]."));
    }

    /// Sincroniza automaticamente qualquer bolsa, arma, joia ou espolio que o jogador dropar no chao
    /// (`object_pool: 0x0abb_e2e8`), replica no chao do amigo e processa coleta com [E].
    fn step_world_drops(&mut self, now: Instant, local: &LocalSnapshot) {
        // 1. Coleta interativa com [E] perto de qualquer bolsa/espolio dropado pelo parceiro
        if key_pressed(VK_E, &mut self.e_prev) {
            let nearest = self
                .remote_drops
                .iter()
                .filter_map(|(&id, d)| {
                    let d2 = dist_sq(local.pos, d.pos);
                    (d2 <= 2.8 * 2.8).then_some((id, d2))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| id);

            if let Some(drop_id) = nearest
                && let Some(drop) = self.remote_drops.remove(&drop_id)
            {
                if drop.ptr != 0 {
                    self.engine.destroy_object(drop.ptr);
                }
                if drop.cash_value > 0 {
                    let _ = self.engine.give_cash(local.ped_ptr, i64::from(drop.cash_value));
                }
                if drop.item_hash != 0 {
                    let _ = self
                        .engine
                        .give_inventory_item_or_cash(local.ped_ptr, drop.item_hash, 1);
                }
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectPickup {
                        sender_slot: self.my_slot(),
                        drop_id,
                    }));
                }
                if drop.cash_value > 0 {
                    self.set_toast(format!("Voce pegou o espolio do chao (+${})!", drop.cash_value));
                } else {
                    self.set_toast("Voce pegou o objeto/bolsa do chao!");
                }
            }
        }

        // 2. Spawna/localiza objetos remotos pendentes no `object_pool`
        let existing_ptrs: Vec<usize> = self
            .baseline_objects
            .iter()
            .copied()
            .chain(self.owned_drops.values().map(|o| o.ptr))
            .chain(self.remote_drops.values().map(|r| r.ptr))
            .filter(|&p| p != 0)
            .collect();

        for r in self.remote_drops.values_mut() {
            if r.model_hash64 == 0 {
                continue;
            }
            if !r.spawn_requested {
                r.spawn_requested = self.engine.spawn_object_direct(r.model_hash64, r.pos, true);
            } else if r.ptr == 0 && r.attach_tries < 30 {
                r.attach_tries += 1;
                if let Some(found) =
                    self.engine
                        .find_new_object_by_hash(r.model_hash64, r.pos, &existing_ptrs)
                {
                    r.ptr = found;
                    self.engine.move_object(found, r.pos, r.heading);
                }
            }
        }

        // 3. Varre `object_pool` a cada 200 ms para detectar bolsas/espolios novos dropados perto de voce
        if now.duration_since(self.last_obj_scan) < OBJECT_SCAN_INTERVAL {
            return;
        }
        self.last_obj_scan = now;

        // Se e a 1a varredura ou o jogador viajou longe (> 35m), atualiza baseline para ignorar cenario estatico
        let moved_far = self
            .baseline_origin
            .is_none_or(|orig| dist_sq(orig, local.pos) > 35.0 * 35.0);
        if moved_far {
            self.baseline_objects.clear();
            for (ptr, _, _, _) in self.engine.scan_objects_near(local.pos, 90.0) {
                self.baseline_objects.insert(ptr);
            }
            self.baseline_origin = Some(local.pos);
            return;
        }

        // Acompanha objetos que voce mesmo dropou (movimento ou coleta pelo proprio jogo)
        let my_slot = self.my_slot();
        let mut removed_owned = Vec::new();
        for (&id, od) in &mut self.owned_drops {
            if od.ptr == 0 {
                continue;
            }
            if !self.engine.is_object_live(od.ptr) {
                removed_owned.push(id);
                continue;
            }
            if let Some((p, h)) = self.engine.entity_pos_heading(od.ptr)
                && dist_sq(p, od.last_pos) > 0.25 * 0.25
            {
                od.last_pos = p;
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectMove {
                        sender_slot: my_slot,
                        drop_id: id,
                        pos: p,
                        heading: h,
                    }));
                }
            }
        }
        for id in removed_owned {
            self.owned_drops.remove(&id);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectPickup {
                    sender_slot: self.my_slot(),
                    drop_id: id,
                }));
            }
        }

        // Detecta objetos NOVOS que apareceram dentro de 4.5 m de voce (bolsas, armas, joias dropadas!)
        if self.peers.is_empty() || self.owned_drops.len() >= 16 {
            return;
        }
        let near = self.engine.scan_objects_near(local.pos, 4.5);
        for (ptr, model_hash64, pos, heading) in near {
            if self.baseline_objects.contains(&ptr)
                || self.owned_drops.values().any(|o| o.ptr == ptr)
                || self.remote_drops.values().any(|r| r.ptr == ptr)
            {
                continue;
            }
            self.baseline_objects.insert(ptr);
            let drop_id = self.alloc_drop_id();
            self.owned_drops.insert(
                drop_id,
                OwnedDrop {
                    ptr,
                    last_pos: pos,
                },
            );
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectDrop {
                    sender_slot: self.my_slot(),
                    drop_id,
                    model_hash64,
                    item_hash: 0,
                    cash_value: 0,
                    pos,
                    heading,
                }));
            }
        }
    }

    fn handle_event(&mut self, now: Instant, local: &LocalSnapshot, ev: CoopEvent) {
        match ev {
            CoopEvent::Revive { target_slot, .. } if target_slot == self.my_slot() => {
                if self.downed_since.take().is_some() {
                    self.engine.set_damage_proof(local.ped_ptr, false);
                    self.engine
                        .set_ped_health(local.ped_ptr, (local.max_hp * 0.50).max(50.0));
                    self.set_toast("Voce foi reanimado pelo parceiro!");
                }
            }
            CoopEvent::EntityHit {
                model,
                pos,
                damage,
                lethal,
                ..
            } if self.is_host() => {
                let mut exclude = vec![local.ped_ptr];
                for p in self.peers.values() {
                    if p.ped_ptr != 0 {
                        exclude.push(p.ped_ptr);
                    }
                }
                let killed = self
                    .engine
                    .apply_remote_hit_to_npc(model, pos, damage, lethal, &exclude);
                if killed && local.wanted == 0 {
                    self.engine.set_wanted_level(local.ped_ptr, 1);
                }
            }
            CoopEvent::Explosion { tag, pos, .. } => {
                self.engine.spawn_explosion(pos, tag);
            }
            CoopEvent::HeistState { .. } => {
                self.heist.apply_remote_event(ev);
            }
            CoopEvent::SwapProtagReq {
                sender_slot,
                want_protag,
            } => {
                self.pending_swap_from = Some((sender_slot, want_protag, now));
                self.set_toast("Parceiro pediu troca Jason<->Lucia! [F11] para aceitar.");
            }
            CoopEvent::SwapProtagAck {
                accepted: true,
                new_host_protag,
                ..
            } => {
                let target = if self.is_host() {
                    Protag::from_u8(new_host_protag)
                } else {
                    Protag::from_u8(new_host_protag).partner()
                };
                self.engine.try_switch_protag(target);
                self.set_toast(format!("Troca concluida: voce agora e {target:?}!"));
            }
            CoopEvent::CrimeReport { min_wanted, .. } if self.is_host() => {
                if min_wanted > local.wanted {
                    self.engine.set_wanted_level(local.ped_ptr, min_wanted);
                }
            }
            CoopEvent::SlowMoRule {
                shared,
                target_scale,
            } => {
                self.cfg.shared_slowmo = shared;
                self.shared_slowmo_target = target_scale;
            }
            CoopEvent::Speech {
                sender_slot,
                category,
                pos,
            } => {
                if let Some(peer) = self.peers.get(&sender_slot)
                    && peer.ped_ptr != 0
                {
                    let _ = self.engine.play_ped_speech(peer.ped_ptr, category);
                }
                // Faz o NPC mais proximo reagir falando/xingando de volta!
                let reply_cat = match category {
                    speech_cat::INSULT | speech_cat::CURSE => speech_cat::CURSE,
                    speech_cat::TAUNT => speech_cat::INSULT,
                    speech_cat::GREET | speech_cat::FRIENDLY => speech_cat::GREET,
                    _ => 0,
                };
                if reply_cat != 0 {
                    let mut exclude = vec![local.ped_ptr];
                    for p in self.peers.values() {
                        if p.ped_ptr != 0 {
                            exclude.push(p.ped_ptr);
                        }
                    }
                    if let Some(npc) = self.engine.find_nearest_npc_around(pos, 10.0, &exclude) {
                        self.pending_speech_reply =
                            Some((npc, reply_cat, now + Duration::from_millis(850)));
                    }
                }
            }
            CoopEvent::ObjectDrop {
                sender_slot,
                drop_id,
                model_hash64,
                item_hash,
                cash_value,
                pos,
                heading,
            } if sender_slot != self.my_slot() => {
                if let Some(old) = self.remote_drops.remove(&drop_id)
                    && old.ptr != 0
                {
                    self.engine.destroy_object(old.ptr);
                }
                self.remote_drops.insert(
                    drop_id,
                    RemoteDrop {
                        ptr: 0,
                        model_hash64,
                        item_hash,
                        cash_value,
                        pos,
                        heading,
                        spawn_requested: false,
                        attach_tries: 0,
                    },
                );
                if cash_value > 0 {
                    self.set_toast(format!(
                        "Parceiro jogou espolio no chao (+${cash_value})! Chegue perto e aperte [E]."
                    ));
                }
            }
            CoopEvent::ObjectMove {
                drop_id,
                pos,
                heading,
                ..
            } => {
                if let Some(r) = self.remote_drops.get_mut(&drop_id) {
                    r.pos = pos;
                    r.heading = heading;
                    if r.ptr != 0 {
                        self.engine.move_object(r.ptr, pos, heading);
                    }
                }
            }
            CoopEvent::ObjectPickup { drop_id, .. } => {
                if let Some(r) = self.remote_drops.remove(&drop_id)
                    && r.ptr != 0
                {
                    self.engine.destroy_object(r.ptr);
                }
                if let Some(o) = self.owned_drops.remove(&drop_id)
                    && o.ptr != 0
                {
                    self.engine.destroy_object(o.ptr);
                }
            }
            _ => {}
        }
    }

    fn send_local_state(&mut self, local: &LocalSnapshot) {
        self.seq = self.seq.wrapping_add(1);
        let sc = script_bridge::local_status();
        let mut flags = 0u16;
        if self.is_host() {
            flags |= pflags::IS_HOST;
        }
        if local.veh_ptr != 0 {
            flags |= pflags::IN_VEHICLE;
        }
        if local.siren_on {
            flags |= pflags::SIREN_ON;
        }
        if sc.shooting {
            flags |= pflags::SHOOTING;
        }
        if sc.aiming {
            flags |= pflags::AIMING;
        }
        if sc.crouching {
            flags |= pflags::CROUCHED;
        }
        if sc.jumping {
            flags |= pflags::JUMPING;
        }
        if sc.running {
            flags |= pflags::RUNNING;
        }
        if sc.sprinting {
            flags |= pflags::SPRINTING;
        }
        if sc.swimming {
            flags |= pflags::SWIMMING;
        }
        if sc.climbing {
            flags |= pflags::CLIMBING;
        }
        if self.downed_since.is_some() {
            flags |= pflags::DOWNED;
        }
        if local.hp <= 0.5 || sc.dead {
            flags |= pflags::DEAD;
        }
        if local.in_mission {
            flags |= pflags::IN_MISSION;
        }
        if self.cfg.shared_slowmo {
            flags |= pflags::SLOWMO_SHARED;
        }
        if self.local_has_duffel {
            flags |= pflags::HAS_DUFFEL;
        }

        let outfit_hash = self.engine.read_ped_outfit_hash(local.ped_ptr);
        let weapon_hash = if sc.weapon != 0 {
            sc.weapon
        } else {
            local.weapon_hash
        };

        let speed = self.local_vel[0].hypot(self.local_vel[1]);
        let gait = if sc.sprinting || speed >= 4.2 {
            3
        } else if sc.running || speed >= 1.8 {
            2
        } else if speed >= 0.35 {
            1
        } else {
            0
        };

        let st = PlayerState {
            slot: self.my_slot(),
            protag: local.protag as u8,
            wanted: local.wanted,
            gait,
            seq: self.seq,
            flags,
            hp: local.hp.clamp(0.0, 10000.0) as i16,
            max_hp: local.max_hp.clamp(1.0, 10000.0) as i16,
            clock_hour: local.clock_hour,
            clock_min: local.clock_min,
            pos: local.pos,
            vel: self.local_vel,
            heading: local.heading,
            weapon_hash,
            outfit_hash,
            weather_hash: local.weather_hash,
            time_scale: local.time_scale,
            veh_model: local.veh_model,
            veh_pos: local.veh_pos,
            veh_heading: local.veh_heading,
            aim_target: sc.aim_target,
        };
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Player(st));
        }
    }

    fn apply_host_entities(&mut self, now: Instant, items: &[EntitySnap]) {
        let changes = self.tracker.step(items);
        for ch in changes {
            match ch {
                SlotChange::Born(idx) => {
                    if let Some(slot) = self.tracker.slot(idx) {
                        self.npc_slots.insert(
                            idx,
                            ReplicatedNpc {
                                ped_ptr: 0,
                                glide: Glide::new(slot.snap.pos, slot.snap.heading, now),
                                last_snap: slot.snap,
                                equipped_weapon: 0,
                                trap_armed: false,
                                loco: None,
                            },
                        );
                    }
                }
                SlotChange::Moved(idx) => {
                    if let (Some(slot), Some(rep)) =
                        (self.tracker.slot(idx), self.npc_slots.get_mut(&idx))
                    {
                        rep.last_snap = slot.snap;
                        rep.glide.push_packet(slot.snap.pos, slot.snap.heading, now);
                    }
                }
                SlotChange::Died(idx) => {
                    if let Some(rep) = self.npc_slots.remove(&idx)
                        && rep.ped_ptr != 0
                    {
                        self.engine.destroy_ped(rep.ped_ptr);
                    }
                }
            }
        }
    }

    fn step_remote_peers(&mut self, now: Instant, local_ped: usize) {
        let mut expired = Vec::new();
        for (&slot, peer) in &mut self.peers {
            if now.duration_since(peer.last_seen) > Duration::from_secs(10) {
                expired.push(slot);
                continue;
            }
            if peer.ped_ptr != 0 && !self.engine.is_ped_live(peer.ped_ptr) {
                script_bridge::remove_puppet(peer.ped_ptr);
                peer.ped_ptr = 0;
                peer.script_handle = [0, 0];
                peer.equipped_weapon = 0;
                peer.applied_outfit = 0;
                peer.loco = None;
            }
            if peer.ped_ptr == 0 && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN {
                let model = match Protag::from_u8(peer.last_state.protag) {
                    Protag::Jason => self.engine.rvas.protag_model_hash_0,
                    Protag::Lucia | Protag::Custom => self.engine.rvas.protag_model_hash_1,
                };
                if let Some(mid) = self.engine.ensure_model_loaded(model)
                    && let Some(ped) = self.engine.spawn_ped_direct(
                        mid,
                        peer.last_state.pos,
                        peer.last_state.heading,
                        true,
                    )
                {
                    self.engine.set_damage_proof(ped, true);
                    let oh = self
                        .engine
                        .dress_metaped(ped, peer.last_state.outfit_hash);
                    let sh = self.engine.get_script_handle(ped).map(|h| h.0).unwrap_or([0, 0]);
                    peer.ped_ptr = ped;
                    peer.script_handle = sh;
                    peer.equipped_weapon = 0;
                    peer.applied_outfit = oh;
                    self.last_spawn_at = now;
                    log_core(
                        &self.cfg.stuff_dir,
                        &format!("Puppet do parceiro (slot {slot}) criado em {ped:#x} (outfit={oh:#x}, handle={:#x}:{:#x})", sh[0], sh[1]),
                    );
                }
            }
            if peer.ped_ptr != 0 {
                if peer.script_handle == [0, 0]
                    && let Some(h) = self.engine.get_script_handle(peer.ped_ptr)
                {
                    peer.script_handle = h.0;
                }
                // Atualiza roupa do parceiro ao vivo se ele trocou de outfit!
                if peer.last_state.outfit_hash != 0
                    && peer.last_state.outfit_hash != peer.applied_outfit
                {
                    let oh = self
                        .engine
                        .dress_metaped(peer.ped_ptr, peer.last_state.outfit_hash);
                    if oh != 0 {
                        peer.applied_outfit = oh;
                    }
                }
                if peer.last_state.weapon_hash != 0
                    && peer.last_state.weapon_hash != peer.equipped_weapon
                {
                    self.engine
                        .give_and_equip_weapon(peer.ped_ptr, peer.last_state.weapon_hash);
                    peer.equipped_weapon = peer.last_state.weapon_hash;
                }
                let want_duffel = (peer.last_state.flags & pflags::HAS_DUFFEL) != 0;
                if want_duffel != peer.applied_duffel {
                    let _ = self.engine.set_ped_duffel_bag(peer.ped_ptr, want_duffel);
                    peer.applied_duffel = want_duffel;
                }

                let is_jumping = (peer.last_state.flags & pflags::JUMPING) != 0;
                if is_jumping && !peer.prev_jumping {
                    peer.jump_seq = peer.jump_seq.wrapping_add(1);
                }
                peer.prev_jumping = is_jumping;

                let peer_in_veh = (peer.last_state.flags & pflags::IN_VEHICLE) != 0
                    && peer.last_state.veh_model != 0;
                if peer_in_veh {
                    if peer.veh_ptr != 0 && !self.engine.is_vehicle_live(peer.veh_ptr) {
                        peer.veh_ptr = 0;
                    }
                    if peer.veh_ptr == 0 && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN {
                        let local_veh = self.engine.current_vehicle();
                        if let Some(veh) = self.engine.find_or_spawn_peer_vehicle(
                            peer.last_state.veh_model,
                            peer.last_state.veh_pos,
                            local_veh,
                        ) {
                            self.engine.move_vehicle(
                                veh,
                                peer.last_state.veh_pos,
                                [0.0; 3],
                                peer.last_state.veh_heading,
                            );
                            self.engine.warp_ped_into_vehicle(peer.ped_ptr, veh, -1);
                            peer.veh_ptr = veh;
                            self.last_spawn_at = now;
                        }
                    }
                } else if peer.veh_ptr != 0 {
                    self.engine.detach_ped_from_vehicle(peer.ped_ptr);
                    peer.veh_ptr = 0;
                }

                if peer_in_veh && peer.veh_ptr != 0 && self.engine.is_vehicle_live(peer.veh_ptr) {
                    let vel = peer.glide.velocity();
                    self.engine.move_vehicle(
                        peer.veh_ptr,
                        peer.last_state.veh_pos,
                        vel,
                        peer.last_state.veh_heading,
                    );
                    self.engine.set_vehicle_siren(
                        peer.veh_ptr,
                        (peer.last_state.flags & pflags::SIREN_ON) != 0,
                    );
                } else {
                    let (pos, h) = peer.glide.sample(now);
                    let mut vel = peer.glide.velocity();
                    if vel[0].hypot(vel[1]) < 0.1 {
                        vel = peer.last_state.vel;
                    }
                    let err_3d = self
                        .engine
                        .entity_pos_heading(peer.ped_ptr)
                        .map(|(cur, _)| dist_sq(cur, pos).sqrt())
                        .unwrap_or(99.0);
                    if err_3d > 22.0 {
                        self.engine.move_ped(peer.ped_ptr, pos, [0.0; 3], h, true);
                    } else if script_bridge::is_active() && peer.script_handle != [0, 0] {
                        let speed_xy = vel[0].hypot(vel[1]);
                        let moving = speed_xy > 0.35 || err_3d > 0.85;
                        let run_spd = if (peer.last_state.flags & pflags::SPRINTING) != 0
                            || peer.last_state.gait >= 3
                            || speed_xy >= 4.2
                            || err_3d > 5.0
                        {
                            3.0
                        } else if (peer.last_state.flags & pflags::RUNNING) != 0
                            || peer.last_state.gait == 2
                            || speed_xy >= 1.9
                            || err_3d > 2.2
                        {
                            2.1
                        } else {
                            1.2
                        };
                        let carrot = if speed_xy > 0.6 {
                            peer.glide.carrot(4.5).unwrap_or(pos)
                        } else {
                            pos
                        };
                        let walk = moving.then_some((carrot, run_spd));
                        let aiming = (peer.last_state.flags & pflags::AIMING) != 0;
                        let aim = aiming.then_some((pos, peer.last_state.aim_target));
                        let crouch = (peer.last_state.flags & pflags::CROUCHED) != 0;
                        script_bridge::upsert_puppet_order(
                            peer.ped_ptr,
                            PuppetOrder {
                                handle: peer.script_handle,
                                walk,
                                aim,
                                crouch,
                                jump_seq: peer.jump_seq,
                                weapon: peer.last_state.weapon_hash,
                            },
                        );
                    } else {
                        self.engine.drive_ped_to_world_pos(
                            peer.ped_ptr,
                            local_ped,
                            pos,
                            vel,
                            h,
                            &mut peer.loco,
                            now,
                        );
                    }
                }
            }
        }
        for slot in expired {
            if let Some(peer) = self.peers.remove(&slot) {
                if peer.ped_ptr != 0 {
                    script_bridge::remove_puppet(peer.ped_ptr);
                    self.engine.destroy_ped(peer.ped_ptr);
                }
                if peer.veh_ptr != 0 {
                    self.engine.destroy_vehicle(peer.veh_ptr);
                }
            }
        }
    }

    fn step_replicated_npcs(&mut self, now: Instant, local_ped: usize) {
        let my_slot = self.my_slot();
        let mut hit_events: Vec<CoopEvent> = Vec::new();

        for rep in self.npc_slots.values_mut() {
            if rep.last_snap.kind != ekind::PED && rep.last_snap.kind != ekind::COP_PED {
                continue;
            }
            if rep.ped_ptr != 0 && !self.engine.is_ped_live(rep.ped_ptr) {
                rep.ped_ptr = 0;
                rep.trap_armed = false;
                rep.loco = None;
            }
            if rep.ped_ptr == 0
                && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN
                && let Some(mid) = self.engine.ensure_model_loaded(rep.last_snap.model)
                && let Some(ped) =
                    self.engine
                        .spawn_ped_direct(mid, rep.last_snap.pos, rep.last_snap.heading, false)
            {
                rep.ped_ptr = ped;
                rep.equipped_weapon = 0;
                rep.trap_armed = false;
                self.last_spawn_at = now;
            }

            if rep.ped_ptr == 0 {
                continue;
            }

            let host_dead = (rep.last_snap.flags & eflags::DEAD) != 0 || rep.last_snap.hp <= 0;
            if host_dead {
                self.engine.set_ped_health(rep.ped_ptr, 0.0);
                rep.trap_armed = false;
                continue;
            }

            if rep.last_snap.weapon != 0 && rep.last_snap.weapon != rep.equipped_weapon {
                self.engine
                    .give_and_equip_weapon(rep.ped_ptr, rep.last_snap.weapon);
                rep.equipped_weapon = rep.last_snap.weapon;
            }

            if !rep.trap_armed {
                self.engine.set_damage_proof(rep.ped_ptr, false);
                self.engine.set_ped_health(rep.ped_ptr, TRAP_HEALTH);
                rep.trap_armed = true;
            } else {
                let (cur_hp, _) = self.engine.ped_health(rep.ped_ptr);
                if cur_hp < TRAP_HEALTH - 1.0 {
                    let dmg = (TRAP_HEALTH - cur_hp).clamp(1.0, 5000.0) as i32;
                    let lethal = dmg >= rep.last_snap.hp as i32;
                    hit_events.push(CoopEvent::EntityHit {
                        sender_slot: my_slot,
                        model: rep.last_snap.model,
                        pos: rep.last_snap.pos,
                        damage: dmg,
                        lethal,
                    });
                    self.engine.set_ped_health(rep.ped_ptr, TRAP_HEALTH);
                }
            }

            let (pos, h) = rep.glide.sample(now);
            let vel = rep.glide.velocity();
            self.engine.drive_ped_to_world_pos(
                rep.ped_ptr,
                local_ped,
                pos,
                vel,
                h,
                &mut rep.loco,
                now,
            );
        }

        if let Some(net) = &self.net {
            for ev in hit_events {
                let _ = net.tx.send(NetOut::Event(ev));
            }
        }
    }

    fn cleanup_replicated_entities(&mut self) {
        self.tracker.clear();
        for (_, rep) in self.npc_slots.drain() {
            if rep.ped_ptr != 0 {
                self.engine.destroy_ped(rep.ped_ptr);
            }
        }
    }

    pub fn shutdown(mut self) {
        SkyTransition::cancel();
        self.sky = None;
        self.engine.set_local_population_suppressed(false);
        self.heist.cancel(&self.engine);
        self.clear_all_remote_entities();
        if let Some(net) = self.net.take() {
            net.stop();
        }
        if let Some(ui) = self.ui.take() {
            ui.stop();
        }
        log_core(&self.cfg.stuff_dir, "coop_core v1.3.0 encerrado com seguranca.");
    }
}
