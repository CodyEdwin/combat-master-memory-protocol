//! CHAMS core: per-frame main-thread loop that colours live player renderers.
//!
//! Discovery path:
//! 1. `PlayerRoot.AllPlayers` static root (list of live `PlayerRoot` objects).
//! 2. For each player, `PlayerRoot.get_TeamId()` gives team classification.
//! 3. `Component.get_gameObject()` -> `GameObject.GetComponentsInChildren(
//!    typeof(Renderer), true)` yields that player's renderer objects.
//! 4. Visibility: `Physics.Linecast` from the local camera to several body
//!    sample points, masking out actor layers. Any unobstructed sample means the
//!    player is "in sight" and gets the green material; otherwise occluded
//!    players get red (enemies) or blue (teammates).
//!
//! All Unity managed calls in this module must run on the Unity main thread;
//! `hook` routes a per-frame `Update` into `on_frame`.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Mutex;

use crate::api::{object_class_name, Api, ImageInfo, OFF_CLASS_STATIC_FIELDS, TYPE_KIND_I4};
use crate::log::{log_line, log_once};
use crate::materials::MaterialFactory;

const OFF_LIST_ITEMS: usize = 0x10;
const OFF_LIST_SIZE: usize = 0x18;
const OFF_ARRAY_LEN: usize = 0x18;
const OFF_ARRAY_DATA: usize = 0x20;
const OFF_PLAYER_STATIC_MYPLAYER: usize = 0x8;
const OFF_PLAYER_STATIC_ALLPLAYERS: usize = 0x18;
const OFF_PLAYER_CAMERA_CONTROLLER: usize = 0x48;
const OFF_PLAYER_POSITION: usize = 0x110;
const OFF_CAMERA_TARGET_POS: usize = 0x1f0;
/// UnityEngine.Object::m_CachedPtr (0 means the native object is destroyed).
const OFF_OBJECT_CACHED_PTR: usize = 0x10;

/// Height offsets (metres above PlayerRoot position) sampled for line of sight.
const BODY_SAMPLES: [f32; 4] = [0.2, 0.7, 1.2, 1.7];
/// Game layers that count as world occluders (from LayerMask.LayerToName):
/// 0=Default, 16=ClimbingColl, 23=Platforms, 24=PlatformsActor, 31=TriggerHittableSurface.
const ENV_LAYER_NAMES: &[&str] = &[
    "default",
    "climbingcoll",
    "platforms",
    "platformsactor",
    "triggerhittablesurface",
];
const FALLBACK_ENV_MASK: i32 = 0x8181_0001u32 as i32;

/// Role of a player for colour selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerRole {
    Local,
    Enemy,
    Team,
}

/// Decide how each player should be coloured from per-player team ids.
///
/// Returns `(use_team_colours, roles)`. Team colours are only used when the
/// game actually reports more than one distinct team id (FFA modes report one
/// shared id or none, in which case everyone except the local player is red).
pub fn classify_teams(
    teams: &[Option<i32>],
    local_index: Option<usize>,
) -> (bool, Vec<PlayerRole>) {
    let distinct: HashSet<i32> = teams.iter().flatten().copied().collect();
    let use_teams = distinct.len() > 1;
    let local_team = local_index.and_then(|i| teams.get(i).copied().flatten());
    let roles = teams
        .iter()
        .enumerate()
        .map(|(i, team)| {
            if Some(i) == local_index {
                PlayerRole::Local
            } else if use_teams && *team == local_team {
                PlayerRole::Team
            } else {
                PlayerRole::Enemy
            }
        })
        .collect();
    (use_teams, roles)
}

/// Material slot for a player's renderers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialChoice {
    Enemy,
    Team,
    Visible,
}

/// Pick the material slot given role + visibility (in sight = green).
pub fn choose_material(role: PlayerRole, visible: bool) -> MaterialChoice {
    if visible {
        MaterialChoice::Visible
    } else if role == PlayerRole::Team {
        MaterialChoice::Team
    } else {
        MaterialChoice::Enemy
    }
}

/// Resolved classes, methods and materials used by the main-thread frame loop.
pub struct Chams {
    api: Api,
    player_root: *mut c_void,
    update_method: *mut c_void,
    get_team_id: *mut c_void,
    team_debug_logged: bool,
    get_game_object: *mut c_void,
    get_components_2: *mut c_void,
    get_components_1: *mut c_void,
    renderer_type: *mut c_void,
    set_shared_material: *mut c_void,
    /// Renderer.SetPropertyBlock(MaterialPropertyBlock) — called with null to
    /// drop per-renderer overrides that could override our material's _Color.
    clear_property_block: *mut c_void,
    physics_linecast: *mut c_void,
    layer_to_name: *mut c_void,
    layers_probe_done: bool,
    env_mask: i32,
    vis_debug_logged: bool,
    first_tick_logged: bool,
    /// false = classic through-wall red for all non-local players (default);
    /// true  = team colours + line-of-sight green (enable via /tmp/cmchams_mode).
    visibility_mode: bool,
    factory: MaterialFactory,

    material_enemy: *mut c_void,
    material_team: *mut c_void,
    material_visible: *mut c_void,
    materials_ready: bool,
    // Strong GC handles for managed objects referenced only from native code.
    _gc_handles: Vec<u32>,

    /// Renderer pointer -> material last assigned.
    applied_renderers: HashMap<usize, *mut c_void>,
    /// Per-player visibility debounce: (last raw value, stable samples).
    visibility_state: HashMap<usize, (bool, u8)>,
    last_reapply_tick: u64,
    ticks: u64,
    last_summary: String,
    last_log_tick: u64,
}

// Chams holds raw IL2CPP pointers and is only used behind a mutex.
unsafe impl Send for Chams {}

impl Chams {
    /// Resolve all classes/methods. Runs from the bootstrap thread (metadata lookups only).
    ///
    /// # Safety
    /// The caller must have attached to a valid IL2CPP domain.
    pub unsafe fn resolve(api: Api, images: &[ImageInfo]) -> Result<Chams, String> {
        let core = "UnityEngine.CoreModule.dll";
        let battle = "_CombatMaster.Battle.dll";
        let client = "_CombatMaster.Client.dll";

        let player_root = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.Gameplay.Player",
            "PlayerRoot",
        );
        let renderer_cls = api.find_class(images, core, "UnityEngine", "Renderer");
        let game_object_cls = api.find_class(images, core, "UnityEngine", "GameObject");
        let physics_cls = api.find_class_any(images, "UnityEngine", "Physics");
        let game_client = api.find_class(images, client, "CombatMaster.Client", "GameClient");
        for (label, ptr) in [
            ("PlayerRoot", player_root),
            ("Renderer", renderer_cls),
            ("GameObject", game_object_cls),
            ("Physics", physics_cls),
            ("GameClient", game_client),
        ] {
            if ptr.is_null() {
                return Err(format!("class lookup failed: {label}"));
            }
        }
        let factory = MaterialFactory::resolve(api, images)?;

        let mut update_method = api.method(game_client, "Update", 0);
        if update_method.is_null() {
            update_method = api.method(player_root, "Update", 0);
        }
        let get_team_id = api.method(player_root, "get_TeamId", 0);
        let get_game_object = api.method(player_root, "get_gameObject", 0);
        let get_components_2 = api.method(game_object_cls, "GetComponentsInChildren", 2);
        let get_components_1 = api.method(game_object_cls, "GetComponentsInChildren", 1);
        let set_shared_material = api.method(renderer_cls, "set_sharedMaterial", 1);
        let clear_property_block = api.method(renderer_cls, "SetPropertyBlock", 1);
        let layer_mask_cls = api.find_class(images, core, "UnityEngine", "LayerMask");
        let layer_to_name = api.method(layer_mask_cls, "LayerToName", 1);
        // Linecast(Vector3 start, Vector3 end, int layerMask, QueryTriggerInteraction)
        let physics_linecast =
            api.method_with_param_kind(physics_cls, "Linecast", 4, 2, TYPE_KIND_I4);
        for (label, ptr) in [
            ("Update", update_method),
            ("get_gameObject", get_game_object),
            ("GetComponentsInChildren(2)", get_components_2),
            ("GetComponentsInChildren(1)", get_components_1),
            ("set_sharedMaterial", set_shared_material),
        ] {
            if ptr.is_null() {
                return Err(format!("method lookup failed: {label}"));
            }
        }
        let renderer_type = (api.type_get_object)((api.class_get_type)(renderer_cls));
        if renderer_type.is_null() {
            return Err("il2cpp_type_get_object(Renderer) returned null".into());
        }
        // Root the System.Type so a GC cycle cannot collect it while we use it.
        let renderer_type_handle = (api.gchandle_new)(renderer_type, 0);

        let material_cls = factory.material_cls;
        let shader_cls = factory.shader_cls;
        log_line(&format!(
            "resolved: PlayerRoot={player_root:p} Renderer={renderer_cls:p} Material={material_cls:p} Shader={shader_cls:p} GameObject={game_object_cls:p} Physics={physics_cls:p} GameClient={game_client:p}"
        ));
        log_line(&format!(
            "methods: Update={update_method:p} get_TeamId={get_team_id:p} get_gameObject={get_game_object:p} GetComponentsInChildren(2)={get_components_2:p} (1)={get_components_1:p} set_sharedMaterial={set_shared_material:p} Linecast={physics_linecast:p}"
        ));
        log_line(&format!(
            "renderer System.Type={renderer_type:p} ({}) handle={renderer_type_handle}",
            object_class_name(renderer_type)
        ));
        Ok(Chams {
            api,
            player_root,
            update_method,
            get_team_id,
            team_debug_logged: false,
            get_game_object,
            get_components_2,
            get_components_1,
            renderer_type,
            set_shared_material,
            clear_property_block,
            physics_linecast,
            layer_to_name,
            layers_probe_done: false,
            env_mask: FALLBACK_ENV_MASK,
            vis_debug_logged: false,
            first_tick_logged: false,
            visibility_mode: std::fs::read_to_string("/tmp/cmchams_mode")
                .map(|s| s.trim().eq_ignore_ascii_case("visibility"))
                .unwrap_or(false),
            factory,
            material_enemy: std::ptr::null_mut(),
            material_team: std::ptr::null_mut(),
            material_visible: std::ptr::null_mut(),
            materials_ready: false,
            _gc_handles: vec![renderer_type_handle],
            applied_renderers: HashMap::new(),
            visibility_state: HashMap::new(),
            last_reapply_tick: 0,
            ticks: 0,
            last_summary: String::new(),
            last_log_tick: 0,
        })
    }

    pub fn update_method(&self) -> *mut c_void {
        self.update_method
    }

    /// Main-thread frame entry point. Returns quickly; real work runs periodically.
    ///
    /// # Safety
    /// Must be called from the Unity main thread with a valid IL2CPP domain.
    pub unsafe fn on_frame(&mut self) {
        if !self.materials_ready {
            match self.factory.create_materials() {
                Some((mats, _)) => {
                    self.material_enemy = mats[0];
                    self.material_team = mats[1];
                    self.material_visible = mats[2];
                    self.materials_ready = true;
                }
                None => return,
            }
        }
        self.ticks += 1;
        // Work roughly every 4th Update call; Update can run many times per frame.
        if self.ticks % 4 != 0 {
            return;
        }
        self.tick();
    }

    unsafe fn invoke0(&self, method: *mut c_void, obj: *mut c_void) -> *mut c_void {
        if method.is_null() {
            return std::ptr::null_mut();
        }
        let mut params: [*mut c_void; 0] = [];
        let (ret, exc) = self.api.invoke(method, obj, &mut params);
        if !exc.is_null() {
            log_once("invoke0-exc", "invoke0 raised a managed exception");
            return std::ptr::null_mut();
        }
        ret
    }

    unsafe fn invoke1(
        &self,
        method: *mut c_void,
        obj: *mut c_void,
        arg: *mut c_void,
    ) -> *mut c_void {
        if method.is_null() {
            return std::ptr::null_mut();
        }
        let mut params = [arg];
        let (ret, exc) = self.api.invoke(method, obj, &mut params);
        if !exc.is_null() {
            log_once("invoke1-exc", "invoke1 raised a managed exception");
            return std::ptr::null_mut();
        }
        ret
    }

    /// Read `List<T>`/`T[]` managed objects into a Vec of element pointers.
    unsafe fn read_collection(&self, obj: *mut c_void) -> Vec<*mut c_void> {
        let mut out = Vec::new();
        if obj.is_null() {
            return out;
        }
        let cls = object_class_name(obj);
        let (container, is_list) = if cls.contains("List`1") {
            let list = *(obj.add(OFF_LIST_ITEMS) as *const *mut c_void);
            (list, true)
        } else if cls.ends_with("[]") {
            (obj, false)
        } else {
            log_once(
                &format!("coll-type-{cls}"),
                &format!("unexpected collection type {cls}"),
            );
            return out;
        };
        if container.is_null() {
            return out;
        }
        let len = if is_list {
            *(obj.add(OFF_LIST_SIZE) as *const i32)
        } else {
            *(container.add(OFF_ARRAY_LEN) as *const i32)
        };
        if !(0..=4096).contains(&len) {
            log_once(
                &format!("coll-len-{len}"),
                &format!("implausible collection size {len} for {cls}"),
            );
            return out;
        }
        for i in 0..len as usize {
            let p = *(container.add(OFF_ARRAY_DATA + i * 8) as *const *mut c_void);
            if !p.is_null() {
                out.push(p);
            }
        }
        out
    }

    /// Read the live `AllPlayers` list fresh from the static root and keep only
    /// entries whose klass pointer is exactly `PlayerRoot` and whose native
    /// `m_CachedPtr` is non-null (guards against stale/destroyed objects).
    unsafe fn read_players(&self) -> Vec<*mut c_void> {
        let statics =
            *((self.player_root as *const u8).add(OFF_CLASS_STATIC_FIELDS) as *const *mut c_void);
        if statics.is_null() {
            return Vec::new();
        }
        let list = *(statics.add(OFF_PLAYER_STATIC_ALLPLAYERS) as *const *mut c_void);
        let raw = self.read_collection(list);
        let mut out = Vec::new();
        for p in raw {
            if p.is_null() || (p as usize) % 8 != 0 {
                continue;
            }
            let klass = *(p as *const *mut c_void);
            let cached = *((p as *const u8).add(OFF_OBJECT_CACHED_PTR) as *const usize);
            if klass == self.player_root && cached != 0 {
                out.push(p);
            } else {
                log_once(
                    &format!("bad-player-{}-{}", klass as usize, cached != 0),
                    &format!(
                        "skipping player {p:p}: klass={klass:p} cached={cached:#x} ({})",
                        object_class_name(p)
                    ),
                );
            }
        }
        out
    }

    unsafe fn local_player(&self) -> *mut c_void {
        let statics =
            *((self.player_root as *const u8).add(OFF_CLASS_STATIC_FIELDS) as *const *mut c_void);
        if statics.is_null() {
            return std::ptr::null_mut();
        }
        *(statics.add(OFF_PLAYER_STATIC_MYPLAYER) as *const *mut c_void)
    }

    /// Get all Renderer components under a PlayerRoot's GameObject.
    unsafe fn player_renderers(&self, player: *mut c_void) -> Vec<*mut c_void> {
        let go = self.invoke0(self.get_game_object, player);
        if go.is_null() {
            return Vec::new();
        }
        let comps = if !self.get_components_2.is_null() {
            let mut include_inactive = true;
            let mut params = [
                self.renderer_type,
                &mut include_inactive as *mut bool as *mut c_void,
            ];
            let (ret, exc) = self.api.invoke(self.get_components_2, go, &mut params);
            if exc.is_null() {
                ret
            } else {
                log_once(
                    "gcc2-exc",
                    "GetComponentsInChildren(Type,bool) raised a managed exception",
                );
                std::ptr::null_mut()
            }
        } else {
            let mut params = [self.renderer_type];
            let (ret, exc) = self.api.invoke(self.get_components_1, go, &mut params);
            if exc.is_null() {
                ret
            } else {
                log_once(
                    "gcc1-exc",
                    "GetComponentsInChildren(Type) raised a managed exception",
                );
                std::ptr::null_mut()
            }
        };
        if comps.is_null() {
            return Vec::new();
        }
        self.read_collection(comps)
    }

    /// Read a player's TeamId via `PlayerRoot.get_TeamId()` (boxed int/enum).
    unsafe fn team_of(&mut self, p: *mut c_void) -> Option<i32> {
        if self.get_team_id.is_null() {
            return None;
        }
        let boxed = self.invoke0(self.get_team_id, p);
        if boxed.is_null() {
            return None;
        }
        let val = *((boxed as *const u8).add(0x10) as *const i32);
        if !self.team_debug_logged {
            self.team_debug_logged = true;
            log_line(&format!(
                "TeamId boxed={boxed:p} class={} value={val}",
                object_class_name(boxed)
            ));
        }
        Some(val)
    }

    /// World position of the local camera (CameraController._targetPos @0x1F0).
    unsafe fn camera_position(&self, local: *mut c_void) -> Option<[f32; 3]> {
        if local.is_null() {
            return None;
        }
        let cam = *((local as *const u8).add(OFF_PLAYER_CAMERA_CONTROLLER) as *const usize);
        if cam == 0 {
            return None;
        }
        let mut pos = [0f32; 3];
        std::ptr::copy_nonoverlapping(
            (cam + OFF_CAMERA_TARGET_POS) as *const u8,
            pos.as_mut_ptr() as *mut u8,
            12,
        );
        if pos.iter().all(|v| v == &0.0) || !pos.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some(pos)
    }

    unsafe fn player_position(&self, p: *mut c_void) -> Option<[f32; 3]> {
        let mut pos = [0f32; 3];
        std::ptr::copy_nonoverlapping(
            (p as *const u8).add(OFF_PLAYER_POSITION),
            pos.as_mut_ptr() as *mut u8,
            12,
        );
        if pos.iter().all(|v| v == &0.0) || !pos.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some(pos)
    }

    /// True if a Physics.Linecast from `from` to `to` hits environment geometry.
    unsafe fn linecast_blocked(&self, from: [f32; 3], to: [f32; 3]) -> bool {
        if self.physics_linecast.is_null() {
            return false;
        }
        let mut a = from;
        let mut b = to;
        let mut mask = self.env_mask;
        let mut qti: i32 = 0; // QueryTriggerInteraction.UseGlobal
        let mut params = [
            a.as_mut_ptr() as *mut c_void,
            b.as_mut_ptr() as *mut c_void,
            &mut mask as *mut i32 as *mut c_void,
            &mut qti as *mut i32 as *mut c_void,
        ];
        let (ret, exc) = self
            .api
            .invoke(self.physics_linecast, std::ptr::null_mut(), &mut params);
        if !exc.is_null() || ret.is_null() {
            log_once(
                "linecast-exc",
                "Physics.Linecast raised a managed exception",
            );
            return true;
        }
        // Boxed System.Boolean: value byte at +0x10.
        *((ret as *const u8).add(0x10)) != 0
    }

    /// Raw visibility: any body sample point reachable from the camera.
    unsafe fn raw_visibility(
        &mut self,
        cam: Option<[f32; 3]>,
        player_pos: Option<[f32; 3]>,
        index: usize,
    ) -> bool {
        let (Some(cam), Some(base)) = (cam, player_pos) else {
            if !self.vis_debug_logged {
                self.vis_debug_logged = true;
                log_line(&format!(
                    "visibility unavailable: cam={:?} player#{index} pos={:?}",
                    cam, player_pos
                ));
            }
            return false;
        };
        let mut visible = false;
        let mut blocked = Vec::new();
        for dy in BODY_SAMPLES {
            let target = [base[0], base[1] + dy, base[2]];
            let b = self.linecast_blocked(cam, target);
            blocked.push(b);
            if !b {
                visible = true;
                break;
            }
        }
        if !self.vis_debug_logged {
            self.vis_debug_logged = true;
            log_line(&format!(
                "visibility cam=({:.2},{:.2},{:.2}) player#{index}=({:.2},{:.2},{:.2}) blocked={blocked:?} mask={:#x} -> {visible}",
                cam[0], cam[1], cam[2], base[0], base[1], base[2], self.env_mask
            ));
        }
        visible
    }

    /// Debounced visibility: requires two consecutive identical samples to flip.
    fn stable_visibility(&mut self, player_key: usize, raw: bool) -> bool {
        let entry = self.visibility_state.entry(player_key).or_insert((raw, 0));
        if entry.0 == raw {
            entry.1 = (entry.1 + 1).min(4);
        } else {
            entry.0 = raw;
            entry.1 = 0;
        }
        entry.0 && entry.1 >= 1
    }

    unsafe fn tick(&mut self) {
        let players = self.read_players();
        if !self.first_tick_logged {
            self.first_tick_logged = true;
            log_line(&format!(
                "tick: players={} mode={}",
                players.len(),
                if self.visibility_mode {
                    "visibility"
                } else {
                    "classic-red"
                }
            ));
        }
        if players.is_empty() {
            if !self.last_summary.is_empty() {
                log_line("players gone: clearing CHAMS state");
                self.last_summary.clear();
            }
            self.applied_renderers.clear();
            self.visibility_state.clear();
            self.last_reapply_tick = 0;
            return;
        }
        // Re-apply every ~6 seconds in case the game reassigns renderer materials.
        if self.last_reapply_tick == 0 || self.ticks.saturating_sub(self.last_reapply_tick) > 90 {
            self.applied_renderers.clear();
            self.last_reapply_tick = self.ticks;
        }
        let local = self.local_player();
        let mut summary = Vec::new();
        let mut newly_applied = 0usize;

        if !self.visibility_mode {
            // Classic mode: every non-local player gets the red through-wall material.
            for (idx, &p) in players.iter().enumerate() {
                if p == local {
                    summary.push(format!("{idx}:L"));
                    continue;
                }
                let renderers = self.player_renderers(p);
                let mut applied = 0usize;
                for r in &renderers {
                    let key = *r as usize;
                    if self.applied_renderers.get(&key).copied() != Some(self.material_enemy) {
                        if !self.clear_property_block.is_null() {
                            let _ =
                                self.invoke1(self.clear_property_block, *r, std::ptr::null_mut());
                        }
                        let _ = self.invoke1(self.set_shared_material, *r, self.material_enemy);
                        self.applied_renderers.insert(key, self.material_enemy);
                        applied += 1;
                    }
                }
                newly_applied += applied;
                summary.push(format!("{idx}:R n={}", renderers.len()));
            }
        } else {
            // Visibility mode: team ids + Physics.Linecast line of sight.
            if !self.layers_probe_done && !self.layer_to_name.is_null() {
                self.layers_probe_done = true;
                let mut parts = Vec::new();
                let mut env_mask_bits: u32 = 0;
                for layer in 0..32i32 {
                    let mut l = layer;
                    let mut params = [&mut l as *mut i32 as *mut c_void];
                    let (ret, exc) =
                        self.api
                            .invoke(self.layer_to_name, std::ptr::null_mut(), &mut params);
                    if exc.is_null() && !ret.is_null() {
                        if let Some(name) = crate::api::read_managed_string(ret) {
                            if !name.is_empty() {
                                let low = name.to_ascii_lowercase();
                                if ENV_LAYER_NAMES.contains(&low.as_str()) {
                                    env_mask_bits |= 1u32 << (layer as u32);
                                }
                                parts.push(format!("{layer}={name}"));
                            }
                        }
                    }
                }
                if env_mask_bits != 0 {
                    self.env_mask = env_mask_bits as i32;
                }
                log_line(&format!(
                    "layers: {} env_mask={:#x}",
                    parts.join(", "),
                    self.env_mask
                ));
            }
            let cam = self.camera_position(local);
            let mut teams: Vec<Option<i32>> = Vec::with_capacity(players.len());
            for &p in &players {
                teams.push(self.team_of(p));
            }
            let local_index = players.iter().position(|&p| p == local);
            let (use_teams, roles) = classify_teams(&teams, local_index);
            let mut vis_dbg = Vec::new();
            for (idx, &p) in players.iter().enumerate() {
                let role = roles[idx];
                if role == PlayerRole::Local {
                    summary.push(format!("{idx}:L"));
                    continue;
                }
                let pos = self.player_position(p);
                let raw_vis = self.raw_visibility(cam, pos, idx);
                let visible = self.stable_visibility(p as usize, raw_vis);
                vis_dbg.push(format!(
                    "{idx}:pos={} raw={raw_vis} vis={visible}",
                    pos.is_some()
                ));
                let choice = choose_material(role, visible);
                let mat = match choice {
                    MaterialChoice::Visible => self.material_visible,
                    MaterialChoice::Team => self.material_team,
                    MaterialChoice::Enemy => self.material_enemy,
                };
                let renderers = self.player_renderers(p);
                let mut applied = 0usize;
                for r in &renderers {
                    let key = *r as usize;
                    if self.applied_renderers.get(&key).copied() != Some(mat) {
                        if !self.clear_property_block.is_null() {
                            let _ =
                                self.invoke1(self.clear_property_block, *r, std::ptr::null_mut());
                        }
                        let _ = self.invoke1(self.set_shared_material, *r, mat);
                        self.applied_renderers.insert(key, mat);
                        applied += 1;
                    }
                }
                newly_applied += applied;
                summary.push(format!(
                    "{idx}:{} n={}",
                    match choice {
                        MaterialChoice::Visible => "V",
                        MaterialChoice::Team => "T",
                        MaterialChoice::Enemy => "E",
                    },
                    renderers.len()
                ));
            }
            if self.ticks < 16 || self.ticks % 240 == 0 {
                log_line(&format!(
                    "vis cam={:?} mask={:#x} players=[{}]",
                    cam,
                    self.env_mask,
                    vis_dbg.join(" ")
                ));
            }
            let _ = use_teams;
        }

        let line = summary.join(" | ");
        let changed = line != self.last_summary;
        let heartbeat = self.ticks.saturating_sub(self.last_log_tick) >= 1800;
        if self.last_summary.is_empty()
            || (changed && self.ticks.saturating_sub(self.last_log_tick) >= 60)
            || heartbeat
        {
            log_line(&format!("apply pass (new={newly_applied}): {line}"));
            self.last_log_tick = self.ticks;
            self.last_summary = line;
        }
    }
}

static CHAMS: Mutex<Option<Chams>> = Mutex::new(None);

/// Store the resolved CHAMS state (called once by the bootstrap thread).
pub fn install(state: Chams) {
    if let Ok(mut g) = CHAMS.lock() {
        *g = Some(state);
    }
}

/// Main-thread frame callback (called from the hooked Update).
pub fn on_frame() {
    if let Ok(mut g) = CHAMS.lock() {
        if let Some(c) = g.as_mut() {
            // SAFETY: called from the hooked Update on the Unity main thread.
            unsafe { c.on_frame() };
        }
    }
}

/// Used by the hook installer to fetch the Update `MethodInfo*`.
pub fn update_method_ptr() -> *mut c_void {
    if let Ok(g) = CHAMS.lock() {
        if let Some(c) = g.as_ref() {
            return c.update_method();
        }
    }
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffa_same_team_ids_are_all_enemies() {
        let teams = [Some(0), Some(0), Some(0)];
        let (use_teams, roles) = classify_teams(&teams, Some(0));
        assert!(!use_teams);
        assert_eq!(
            roles,
            vec![PlayerRole::Local, PlayerRole::Enemy, PlayerRole::Enemy]
        );
    }

    #[test]
    fn distinct_team_ids_colour_teammates_blue() {
        let teams = [Some(1), Some(2), Some(1), None];
        let (use_teams, roles) = classify_teams(&teams, Some(0));
        assert!(use_teams);
        assert_eq!(
            roles,
            vec![
                PlayerRole::Local,
                PlayerRole::Enemy,
                PlayerRole::Team,
                PlayerRole::Enemy
            ]
        );
    }

    #[test]
    fn missing_team_ids_fall_back_to_enemy() {
        let teams = [None, None, None];
        let (use_teams, roles) = classify_teams(&teams, Some(1));
        assert!(!use_teams);
        assert_eq!(
            roles,
            vec![PlayerRole::Enemy, PlayerRole::Local, PlayerRole::Enemy]
        );
    }

    #[test]
    fn visible_always_uses_green() {
        assert_eq!(
            choose_material(PlayerRole::Enemy, true),
            MaterialChoice::Visible
        );
        assert_eq!(
            choose_material(PlayerRole::Team, true),
            MaterialChoice::Visible
        );
        assert_eq!(
            choose_material(PlayerRole::Enemy, false),
            MaterialChoice::Enemy
        );
        assert_eq!(
            choose_material(PlayerRole::Team, false),
            MaterialChoice::Team
        );
        assert_eq!(
            choose_material(PlayerRole::Local, false),
            MaterialChoice::Enemy
        );
    }
}
