//! CHAMS core: per-frame main-thread loop that colours live player renderers.
//!
//! Discovery path:
//! 1. `PlayerRoot.AllPlayers` static root (list of live `PlayerRoot` objects).
//! 2. `Resources.FindObjectsOfTypeAll(typeof(Renderer))` yields every loaded
//!    Renderer. Only actor layers are kept: 14 Player, 15 PlayerRagdoll,
//!    17 PlayerWeapon, 18 PlayerObstacle, 19 Actor. Dead players/ragdolls are
//!    filtered by `PlayerHealth._lastKnowHealth` instead of by layer.
//! 3. Each kept renderer is assigned to the nearest `PlayerRoot` within 1.8 m
//!    horizontally and 2.8 m vertically of the player position. The visible
//!    character/weapon meshes are not children of `PlayerRoot`'s GameObject, so
//!    position matching is what ties them to a player. The local player is skipped.
//! 4. Per-renderer visibility: `Physics.Linecast` from the local camera to five
//!    points around the renderer world bounds (centre, top, bottom, left, right).
//!    Any unobstructed sample means that part is in view -> green material;
//!    otherwise the part is behind something -> red through-wall material.
//!
//! All Unity managed calls in this module must run on the Unity main thread;
//! `hook` routes a per-frame `Update` into `on_frame`.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Mutex;

use crate::api::{
    object_class_name, Api, ImageInfo, MI_METHOD_PTR, OFF_CLASS_STATIC_FIELDS, TYPE_KIND_I4,
};
use crate::log::{log_line, log_once};
use crate::materials::MaterialFactory;

const OFF_LIST_ITEMS: usize = 0x10;
const OFF_LIST_SIZE: usize = 0x18;
const OFF_ARRAY_LEN: usize = 0x18;
const OFF_ARRAY_DATA: usize = 0x20;
const OFF_PLAYER_STATIC_MYPLAYER: usize = 0x8;
const OFF_PLAYER_STATIC_ALLPLAYERS: usize = 0x18;
const OFF_PLAYER_CAMERA_CONTROLLER: usize = 0x48;
const OFF_CAMERA_WORLD_ROT: usize = 0x114;
const OFF_CAMERA_RENDER_CAMERA: usize = 0x210;
const OFF_CAMERA_FOV: usize = 0x248;
/// Render camera pose: (position, forward, up, right, vertical FOV).
type CameraPose = ([f32; 3], [f32; 3], [f32; 3], [f32; 3], f32);
const OFF_PLAYER_HEALTH: usize = 0xb8;
const OFF_PLAYER_POSITION: usize = 0x110;
/// `PlayerRoot._playerMovement` (PlayerMovement*) — the per-player gravity knob
/// `_gravityForce` lives at +0xc8 inside it (docs/FINDINGS.md).
const OFF_PLAYER_MOVEMENT: usize = 0xb0;
const OFF_MOVEMENT_GRAVITY: usize = 0xc8;
/// PlayerRoot._cachedPlayerData (Photon.Bolt.NetPlayerData*), the identity the
/// scoreboard team lists contain (docs/FINDINGS.md § Team).
const OFF_PLAYER_CACHED_PLAYER_DATA: usize = 0x150;
/// Scoreboard team lists: `_bluePlayers`/`_playerTeamPlayers` @0x48 and
/// `_redPlayers`/`_enemyTeamPlayers` @0x50 for every board class.
const OFF_SCOREBOARD_TEAM_A: usize = 0x48;
const OFF_SCOREBOARD_TEAM_B: usize = 0x50;
/// Team id published for a player on list A / list B (`0` = unknown).
const TEAM_A: u8 = 1;
const TEAM_B: u8 = 2;
/// How often (in ticks) the live scoreboard may be re-discovered with
/// `Resources.FindObjectsOfTypeAll`. The cached object is re-read every publish;
/// only the scan itself is throttled, because it walks every loaded object.
const TEAM_SCAN_INTERVAL: u64 = 300;
/// PlayerHealth._lastKnowHealth (i32, 0 while dead/respawning).
const OFF_HEALTH_LAST_KNOWN: usize = 0xd0;
/// UnityEngine.Object::m_CachedPtr (0 means the native object is destroyed).
const OFF_OBJECT_CACHED_PTR: usize = 0x10;

/// PlayerRoot._bodyHitbox (BoltHitbox*, bolt.dll). Points at the static
/// local-space collision template, not a world position.
const OFF_PLAYER_BODY_HITBOX: usize = 0x50;
/// PlayerRoot._headHitbox (BoltHitbox*, bolt.dll).
const OFF_PLAYER_HEAD_HITBOX: usize = 0x58;
/// BoltHitbox._center (Vector3, local space relative to the PlayerRoot).
const OFF_HITBOX_CENTER: usize = 0x28;
/// BoltHitbox._boxSize (Vector3, full extents).
const OFF_HITBOX_BOX_SIZE: usize = 0x34;

/// Vertical span covered by a hitbox box: `center ± boxSize/2` on Y.
/// Pure so the geometry documented in docs/FINDINGS.md can be unit tested.
fn hitbox_y_span(center_y: f32, box_y: f32) -> (f32, f32) {
    let half = box_y.abs() * 0.5;
    (center_y - half, center_y + half)
}

/// UnityEngine.MeshTopology.Lines (Triangles=0, Quads=2, Lines=3,
/// LineStrip=4, Points=5). Passed to Mesh.SetIndices for the wireframe view.
const MESH_TOPOLOGY_LINES: i32 = 3;
/// UnityEngine.MeshTopology.Triangles, used to restore the original submesh.
const MESH_TOPOLOGY_TRIANGLES: i32 = 0;

/// Expand a triangle index list into the Line topology index list for the
/// wireframe view: every triangle (a, b, c) becomes the three edges
/// (a, b, b, c, c, a). Pure so it can be unit tested without Unity.
fn triangles_to_line_indices(triangles: &[i32]) -> Vec<i32> {
    let mut out = Vec::with_capacity(triangles.len() * 2);
    for &[a, b, c] in triangles.as_chunks::<3>().0 {
        out.extend_from_slice(&[a, b, b, c, c, a]);
    }
    out
}

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
}

/// Renderer layers that can belong to a player model: 14 Player,
/// 15 PlayerRagdoll (the visible character body uses this layer while alive
/// too), 17 PlayerWeapon, 18 PlayerObstacle, 19 Actor. Dead ragdolls are not
/// excluded by layer; they are filtered by the owner's health (see
/// `health_alive` / `player_alive`).
const ACTOR_LAYERS: [i32; 5] = [14, 15, 17, 18, 19];

fn is_actor_layer(layer: i32) -> bool {
    ACTOR_LAYERS.contains(&layer)
}

/// Layers that make up a character's own body: 14 Player, 15 PlayerRagdoll.
/// Weapons (17), obstacles (18) and props (19) are excluded because their
/// visibility says nothing about whether the *character* can be seen.
fn is_body_layer(layer: i32) -> bool {
    layer == 14 || layer == 15
}

/// A player counts as "in sight" when any of their body renderers is currently
/// classified visible by the debounced CHAMS visibility state (the same state
/// that colours them green). Occluded means every body part is behind
/// geometry. Non-body parts are ignored.
fn any_body_part_visible(parts: impl Iterator<Item = (i32, bool)>) -> bool {
    parts
        .filter(|(layer, _)| is_body_layer(*layer))
        .any(|(_, visible)| visible)
}

/// Sample points around a world-space renderer AABB: centre, top, bottom,
/// right and left. A part is "in view" if any of these is unobstructed.
fn bounds_samples(center: [f32; 3], extents: [f32; 3]) -> [[f32; 3]; 5] {
    [
        center,
        [center[0], center[1] + extents[1] * 0.5, center[2]],
        [center[0], center[1] - extents[1] * 0.5, center[2]],
        [center[0] + extents[0] * 0.6, center[1], center[2]],
        [center[0] - extents[0] * 0.6, center[1], center[2]],
    ]
}

/// Debounce one renderer with hysteresis: a colour only flips after two
/// consecutive samples agree on the new visibility state. `entry.0` is the
/// stable "in sight" state, `entry.1` is a signed raw streak (positive = clear,
/// negative = blocked).
fn stable_visibility_step(entry: &mut (bool, i8), raw: bool) -> bool {
    if raw {
        entry.1 = if entry.1 > 0 { (entry.1 + 1).min(4) } else { 1 };
        if entry.1 >= 2 {
            entry.0 = true;
        }
    } else {
        entry.1 = if entry.1 < 0 {
            (entry.1 - 1).max(-4)
        } else {
            -1
        };
        if entry.1 <= -2 {
            entry.0 = false;
        }
    }
    entry.0
}

/// UnityEngine.Object::m_CachedPtr != 0 means the native object is still alive.
fn is_alive(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    unsafe { *((obj as *const u8).add(OFF_OBJECT_CACHED_PTR) as *const usize) != 0 }
}

/// A player is dead when a valid PlayerHealth reports `_lastKnowHealth <= 0`.
/// Missing or implausible health reads are treated as alive (unknown).
fn health_alive(health_valid: bool, health: i32) -> bool {
    if !health_valid || !(-1_000..=100_000).contains(&health) {
        return true;
    }
    health > 0
}

fn pick_material(visible: bool, occluded: *mut c_void, in_sight: *mut c_void) -> *mut c_void {
    if visible {
        in_sight
    } else {
        occluded
    }
}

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

/// Live world-space skeleton points for one character, read from the
/// `SkinnedMeshRenderer` bone array. These follow the current animation frame
/// (crouch, prone, slide, jump), unlike `Renderer.bounds` which is a cached
/// local-space AABB that does not.
#[derive(Clone, Copy, Default)]
pub struct BonePoints {
    pub head: Option<[f32; 3]>,
    pub neck: Option<[f32; 3]>,
    pub chest: Option<[f32; 3]>,
    pub hips: Option<[f32; 3]>,
    /// Lowest bone in the skeleton (foot/toe). Anchors the ESP box bottom on
    /// the real rendered model rather than a guessed offset below the hips.
    pub lowest: Option<[f32; 3]>,
    /// True when a bone matched by name (Head/Neck/Spine/Hips). Weapons and
    /// props have skinned bones too but never these names, so this is what
    /// separates a character body skeleton from a gun.
    pub named: bool,
    pub valid: bool,
}

/// Host-lobby applier (opt-in control file `/tmp/cmaim_host_lobby`).
///
/// The live creation data is reached by a static-anchored pointer chain, never
/// an arena scan (a full scan in the lobby is exactly the stall the lag fix
/// removed):
/// `BaseGameModeSystem` static `Ref` (+0x0 in the statics block) holds the
/// live `<mode>GameModeSystem`, and `BaseGameModeSystem<T>._creationData` is at
/// +0x50 on that object (live KC and DM dumps both place it there).
const OFF_MODE_SYSTEM_STATIC_REF: usize = 0x0;
const OFF_MODE_SYSTEM_CREATION_DATA: usize = 0x50;
/// `BaseGameModeSystem<T>._playerScoreSystem` (+0x68) is the live
/// `DistributePlayerScoreSystem` for that mode system (cross-checked live:
/// it equals the instance whose `_gameModeSystem` matches the `Ref` static).
const OFF_MODE_SYSTEM_PLAYER_SCORE: usize = 0x68;
/// `DistributePlayerScoreSystem._gameModeSystem` (+0x10) and the award
/// multiplier `_scoreMultiplier` (+0x18, f32) the XP page edits.
const OFF_SCORE_SYSTEM_MODE: usize = 0x10;
const OFF_SCORE_SYSTEM_MULT: usize = 0x18;
/// Run the applier about once a second (Update ticks, not rendered frames).
const LOBBY_APPLY_INTERVAL: u64 = 60;

/// Skeleton layout of one `SkinnedMeshRenderer`, resolved once.
///
/// `skinned_bone_points` identifies anatomically named bones by calling the
/// managed `Transform.get_name` for every bone. That cost a managed invoke per
/// bone, for every body renderer of every player, on every publish tick even
/// though a renderer's bone order never changes. Resolve it once and keep only
/// the indices; later frames call `get_position` alone.
#[derive(Clone, Default)]
pub struct BoneRoleMap {
    /// Bone array length the map was built for; a change invalidates it.
    pub len: usize,
    pub head: Option<usize>,
    pub neck: Option<usize>,
    pub chest: Option<usize>,
    pub hips: Option<usize>,
    /// Number of bones whose name matched a humanoid role (0 = not a body).
    pub named: u32,
}

impl BoneRoleMap {
    /// Fold one bone's name into the role map, keeping the first match per role.
    pub fn record(&mut self, index: usize, name: &str) {
        let lower = name.to_ascii_lowercase();
        if lower.contains("head") && self.head.is_none() {
            self.head = Some(index);
            self.named += 1;
        } else if lower.contains("neck") && self.neck.is_none() {
            self.neck = Some(index);
            self.named += 1;
        } else if lower.contains("spine") && self.chest.is_none() {
            self.chest = Some(index);
            self.named += 1;
        } else if (lower.contains("hip") || lower.contains("pelvis")) && self.hips.is_none() {
            self.hips = Some(index);
            self.named += 1;
        }
    }

    /// True when this skeleton looks like a character body, not a weapon/prop.
    pub fn is_humanoid(&self) -> bool {
        self.named > 0
    }
}

/// Resolved classes, methods and materials used by the main-thread frame loop.
pub struct Chams {
    api: Api,
    player_root: *mut c_void,
    update_method: *mut c_void,
    silent_aim_method: *mut c_void,
    renderer_type: *mut c_void,
    /// Strong GC handle rooting `renderer_type` for the helper's lifetime.
    _renderer_type_handle: *mut c_void,
    set_shared_material: *mut c_void,
    /// Replace every material slot of a multi-submesh Renderer.
    get_shared_materials: *mut c_void,
    set_shared_materials: *mut c_void,
    /// Scene renderer discovery: `Resources.FindObjectsOfTypeAll(typeof(Renderer))`.
    /// The visible character models/weapons are NOT children of PlayerRoot's
    /// GameObject; they are located by matching renderer world positions to
    /// PlayerRoot positions.
    /// UnityEngine.SkinnedMeshRenderer bone accessors. `get_bones` returns a
    /// `Transform[]` whose world positions are the *animated* skeleton, i.e. the
    /// real model pose (crouch/prone/slide follow the animation). This is the
    /// only source that tracks posture; `Renderer.bounds` is a static local AABB.
    smr_get_bones: *mut c_void,
    /// UnityEngine.Transform.get_name / Object.get_name for bone identification.
    transform_get_name: *mut c_void,
    resources_find_all: *mut c_void,
    bounds_getter: *mut c_void,
    comp_get_transform: *mut c_void,
    comp_get_game_object: *mut c_void,
    go_get_layer: *mut c_void,
    transform_get_position: *mut c_void,
    transform_get_forward: *mut c_void,
    transform_get_right: *mut c_void,
    transform_get_up: *mut c_void,
    /// Renderer wrappers from the last `FindObjectsOfTypeAll` snapshot, kept
    /// alive by rooting the managed array (`renderers_array_handle`).
    all_renderers: Vec<*mut c_void>,
    renderers_array_handle: *mut c_void,
    old_renderers_array_handle: *mut c_void,
    actor_renderers: HashMap<usize, Vec<*mut c_void>>,
    renderer_layers: HashMap<usize, i32>,
    /// Bone-index -> anatomical role for a renderer's skeleton, resolved once.
    ///
    /// The skeleton layout (bone count and which index is head/neck/chest/hips)
    /// is fixed for a character model, but `skinned_bone_points` was resolving
    /// it by calling the managed `Transform.get_name` for every bone of every
    /// body renderer of every player on each publish tick. Those names never
    /// change for a given renderer, so resolve them once and cache the indices;
    /// every later frame only needs `get_position` per bone.
    bone_roles: HashMap<usize, BoneRoleMap>,
    /// `CombatMaster.Battle.ProtocolTokens.GameModeSystemCreationData` class,
    /// the object the host's match rules live in. Null when unresolved.
    creation_data_cls: *mut c_void,
    /// `CombatMaster.Battle.GameSession.BaseGameModeSystem` class, whose
    /// static `Ref` holds the live mode system (and from it `_creationData`).
    mode_system_cls: *mut c_void,
    /// Last host-lobby rule text applied, so the control file is re-read only
    /// when it changes and the log does not repeat on an unchanged lobby.
    last_lobby_rules: Option<String>,
    /// Last tick the low-gravity applier ran.
    last_gravity_tick: u64,
    /// True while a gravity modifier is being applied.
    gravity_active: bool,
    /// `PlayerMovement*` -> the game's own `_gravityForce` value, captured
    /// before the first write so repeated applies never compound.
    gravity_base: HashMap<usize, f32>,
    /// Tick of the last host-lobby applier run.
    last_lobby_tick: u64,
    /// True once the applier has logged that it found the live creation data.
    lobby_target_logged: bool,
    /// True while a host-lobby rule set is being enforced (control file on).
    lobby_active: bool,
    /// `CombatMaster.Battle.GameSession.DistributePlayerScoreSystem` class: the
    /// live award multiplier (`_scoreMultiplier` at +0x18) the XP page edits.
    /// Null when unresolved.
    score_system_cls: *mut c_void,
    /// Resolved scoreboard classes used to map `PlayerRoot._cachedPlayerData`
    /// to a team id. Every team board stores the two `List<NetPlayerData>`
    /// at the same offsets (`_bluePlayers`/`_redPlayers` or
    /// `_playerTeamPlayers`/`_enemyTeamPlayers`, both +0x48 / +0x50), so one
    /// read pair gives two disjoint sets. Empty when the lookup failed, in
    /// which case no `team` line is published.
    scoreboard_classes: Vec<*mut c_void>,
    /// The live scoreboard object found by `Resources.FindObjectsOfTypeAll`,
    /// cached so the scan does not repeat every publish. Cleared when the
    /// object dies (match end / requeue).
    team_scoreboard: *mut c_void,
    /// Tick of the last scoreboard discovery scan (throttles the scan itself).
    team_scan_tick: u64,
    /// `Il2CppType*` `System.Type` per scoreboard class, rooted so the managed
    /// Type object stays alive across `FindObjectsOfTypeAll` calls.
    team_type_cache: HashMap<usize, (*mut c_void, *mut c_void)>,
    team_type_handles: Vec<*mut c_void>,
    /// Last `(instance, value)` written to the live score system, so the
    /// applier only logs when it actually changes something.
    last_xp_mult: Option<(usize, f32)>,
    player_sig: Vec<usize>,
    last_map_tick: u64,
    physics_linecast: *mut c_void,
    layer_to_name: *mut c_void,
    layers_probe_done: bool,
    env_mask: i32,
    first_tick_logged: bool,
    /// True after the one-off BoltHitbox template geometry log.
    hitboxes_logged: bool,
    /// True once a match's `AllPlayers` list becomes non-empty.
    match_active: bool,
    factory: MaterialFactory,

    material_enemy: *mut c_void,
    material_visible: *mut c_void,
    materials_ready: bool,
    occluded_color: [f32; 4],
    visible_color: [f32; 4],

    // Live GUI toggles resolved at startup.
    cheat_toggles: crate::cheats::Toggles,
    cheat_on_ads_input: usize,
    cheat_canted_patch: Option<Vec<(usize, u8)>>,
    smr_get_shared_mesh: *mut c_void,
    mf_get_shared_mesh: *mut c_void,
    go_get_component: *mut c_void,
    mesh_filter_type: *mut c_void,
    mesh_get_submesh_count: *mut c_void,
    mesh_get_triangles: *mut c_void,
    mesh_get_is_readable: *mut c_void,
    mesh_set_indices: *mut c_void,
    array_create_instance: *mut c_void,
    int32_type: *mut c_void,
    wireframe_on: bool,
    wireframe_modified: HashSet<usize>,
    wireframe_saved: Vec<(*mut c_void, i32, *mut c_void, *mut c_void)>,

    /// Renderer pointer -> material last assigned.
    applied_renderers: HashMap<usize, *mut c_void>,
    /// Renderer pointer -> (original sharedMaterials slots, GC handles keeping
    /// those original Material wrappers alive), saved before the first overwrite
    /// so dead players/leftover parts can be restored safely.
    original_materials: HashMap<usize, (Vec<*mut c_void>, Vec<*mut c_void>)>,
    /// Per-renderer visibility debounce: (stable visible, signed raw streak).
    visibility_state: HashMap<usize, (bool, i8)>,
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
        let view = "_CombatMaster.View.dll";

        let player_root = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.Gameplay.Player",
            "PlayerRoot",
        );
        let renderer_cls = api.find_class(images, core, "UnityEngine", "Renderer");
        let game_object_cls = api.find_class(images, core, "UnityEngine", "GameObject");
        let resources_cls = api.find_class(images, core, "UnityEngine", "Resources");
        let component_cls = api.find_class(images, core, "UnityEngine", "Component");
        let transform_cls = api.find_class(images, core, "UnityEngine", "Transform");
        let physics_cls = api.find_class_any(images, "UnityEngine", "Physics");
        let game_client = api.find_class(images, client, "CombatMaster.Client", "GameClient");
        for (label, ptr) in [
            ("PlayerRoot", player_root),
            ("Renderer", renderer_cls),
            ("GameObject", game_object_cls),
            ("Resources", resources_cls),
            ("Component", component_cls),
            ("Transform", transform_cls),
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
        let player_arming = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.Gameplay.Player",
            "PlayerArming",
        );
        let silent_aim_method = if player_arming.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(player_arming, "GetRandomSpreadDirection", 6)
        };
        let method_code = |mi: *mut c_void| -> usize {
            if mi.is_null() {
                0
            } else {
                *(mi.add(MI_METHOD_PTR) as *const usize)
            }
        };
        let cheat_on_ads_input = if player_arming.is_null() {
            0
        } else {
            method_code(api.method(player_arming, "OnAdsInput", 1))
        };
        let mesh_cls = api.find_class(images, core, "UnityEngine", "Mesh");
        let smr_cls = api.find_class(images, core, "UnityEngine", "SkinnedMeshRenderer");
        let array_cls = api.find_class_any(images, "System", "Array");
        let int32_cls = api.find_class_any(images, "System", "Int32");
        let smr_get_shared_mesh = if smr_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(smr_cls, "get_sharedMesh", 0)
        };
        // Real skeleton access: SkinnedMeshRenderer.bones gives the live array
        // of bone Transforms, so a bone's world position is its Transform
        // position. This follows animation (crouch/prone/slide/jump) unlike
        // Renderer.bounds, which is a cached local AABB that does not.
        let smr_get_bones = if smr_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(smr_cls, "get_bones", 0)
        };
        let mesh_filter_cls = api.find_class(images, core, "UnityEngine", "MeshFilter");
        let mf_get_shared_mesh = if mesh_filter_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(mesh_filter_cls, "get_sharedMesh", 0)
        };
        let go_get_component =
            api.method_with_param_kind(game_object_cls, "GetComponent", 1, 0, 0x12);
        let mesh_filter_type = if mesh_filter_cls.is_null() {
            std::ptr::null_mut()
        } else {
            (api.type_get_object)((api.class_get_type)(mesh_filter_cls))
        };
        let mesh_get_submesh_count = if mesh_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(mesh_cls, "get_subMeshCount", 0)
        };
        let mesh_get_triangles = if mesh_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(mesh_cls, "GetTriangles", 1)
        };
        let mesh_get_is_readable = if mesh_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(mesh_cls, "get_isReadable", 0)
        };
        let mesh_set_indices = if mesh_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.method(mesh_cls, "SetIndices", 3)
        };
        let array_create_instance = if array_cls.is_null() {
            std::ptr::null_mut()
        } else {
            let with_int =
                api.method_with_param_kind(array_cls, "CreateInstance", 2, 1, TYPE_KIND_I4);
            if with_int.is_null() {
                api.method(array_cls, "CreateInstance", 2)
            } else {
                with_int
            }
        };
        let int32_type = if int32_cls.is_null() {
            std::ptr::null_mut()
        } else {
            (api.type_get_object)((api.class_get_type)(int32_cls))
        };
        crate::log::log_once(
            "array-create-resolution",
            &format!(
                "array resolve: Array={array_cls:p} Int32={int32_cls:p} CreateInstance={array_create_instance:p} int32_type={int32_type:p}"
            ),
        );
        let set_shared_material = api.method(renderer_cls, "set_sharedMaterial", 1);
        let get_shared_materials = api.method(renderer_cls, "get_sharedMaterials", 0);
        let set_shared_materials = api.method(renderer_cls, "set_sharedMaterials", 1);
        let bounds_getter = api.method(renderer_cls, "get_bounds", 0);
        let resources_find_all = api.method(resources_cls, "FindObjectsOfTypeAll", 1);
        let comp_get_transform = api.method(component_cls, "get_transform", 0);
        let comp_get_game_object = api.method(component_cls, "get_gameObject", 0);
        let go_get_layer = api.method(game_object_cls, "get_layer", 0);
        let transform_get_position = api.method(transform_cls, "get_position", 0);
        let transform_get_forward = api.method(transform_cls, "get_forward", 0);
        let transform_get_right = api.method(transform_cls, "get_right", 0);
        let transform_get_up = api.method(transform_cls, "get_up", 0);
        // Component.get_name is inherited from UnityEngine.Object; used to
        // identify skeleton bones (head/neck/spine) once the bone array is read.
        let transform_get_name = api.method(transform_cls, "get_name", 0);
        let layer_mask_cls = api.find_class(images, core, "UnityEngine", "LayerMask");
        // Host-lobby applier: the host's match rules live in
        // `GameModeSystemCreationData`; resolve its class so the applier can
        // verify a candidate object before touching it, and the
        // `BaseGameModeSystem` class whose static `Ref` anchors the live mode
        // system (no arena scan).
        let creation_data_cls = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.ProtocolTokens",
            "GameModeSystemCreationData",
        );
        let mode_system_cls = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.GameSession",
            "BaseGameModeSystem",
        );
        // The live award system: `DistributePlayerScoreSystem._scoreMultiplier`
        // (+0x18) is the field the game actually multiplies the end-of-match
        // award by (the creation-data `ScoreMultiplier` proved inert live).
        let score_system_cls = api.find_class(
            images,
            battle,
            "CombatMaster.Battle.GameSession",
            "DistributePlayerScoreSystem",
        );
        // Scoreboards: the only verified live source of team membership.
        // `_bluePlayers`/`_redPlayers` (Kc/Tdm/SND/CTF boards) and
        // `_playerTeamPlayers`/`_enemyTeamPlayers` (DO/DS boards) are both
        // @0x48 and @0x50, so one read gives two disjoint sets — see
        // docs/FINDINGS.md § Team. Resolved optionally so a build without them
        // just publishes no team ids.
        let scoreboard_classes: Vec<*mut c_void> = [
            "KcScoreboard",
            "TdmScoreboard",
            "SNDScoreBoard",
            "CTFScoreBoard",
            "DOScoreBoard",
            "DSScoreBoard",
        ]
        .into_iter()
        .filter_map(|name| {
            let k = api.find_class(images, view, "CombatMaster.View.UI", name);
            if k.is_null() {
                None
            } else {
                Some(k)
            }
        })
        .collect();
        if scoreboard_classes.is_empty() {
            crate::log::log_once(
                "no-scoreboard-classes",
                "scoreboard class lookup failed; per-player team ids unavailable (teammate filter disabled)",
            );
        }
        if creation_data_cls.is_null() || mode_system_cls.is_null() {
            crate::log::log_once(
                "lobby-no-class",
                &format!(
                    "host lobby: class lookup failed (creation_data={creation_data_cls:p} \
                     mode_system={mode_system_cls:p}); applier disabled"
                ),
            );
        }
        let layer_to_name = api.method(layer_mask_cls, "LayerToName", 1);
        // Linecast(Vector3 start, Vector3 end, int layerMask, QueryTriggerInteraction)
        let physics_linecast =
            api.method_with_param_kind(physics_cls, "Linecast", 4, 2, TYPE_KIND_I4);
        for (label, ptr) in [
            ("Update", update_method),
            ("set_sharedMaterial", set_shared_material),
            ("get_bounds", bounds_getter),
            ("Resources.FindObjectsOfTypeAll", resources_find_all),
            ("Component.get_transform", comp_get_transform),
            ("Component.get_gameObject", comp_get_game_object),
            ("GameObject.get_layer", go_get_layer),
            ("Transform.get_position", transform_get_position),
        ] {
            if ptr.is_null() {
                return Err(format!("method lookup failed: {label}"));
            }
        }
        // Skeleton accessors are additive: log when absent so a game build that
        // strips them degrades to the old bounds path instead of failing startup.
        for (label, ptr) in [
            ("SkinnedMeshRenderer.get_bones", smr_get_bones),
            ("Transform.get_name", transform_get_name),
        ] {
            if ptr.is_null() {
                crate::log::log_once(
                    "bone-method-missing",
                    &format!("bone method lookup failed: {label} (bones unavailable)"),
                );
            }
        }
        let renderer_type = (api.type_get_object)((api.class_get_type)(renderer_cls));
        if renderer_type.is_null() {
            return Err("il2cpp_type_get_object(Renderer) returned null".into());
        }
        let renderer_type_handle = (api.gchandle_new)(renderer_type, 0);
        if renderer_type_handle.is_null() {
            return Err("il2cpp_gchandle_new(Renderer Type) returned null".into());
        }
        let material_cls = factory.material_cls;
        let shader_cls = factory.shader_cls;
        log_line(&format!(
            "resolved: PlayerRoot={player_root:p} Renderer={renderer_cls:p} Material={material_cls:p} Shader={shader_cls:p} Resources={resources_cls:p} Physics={physics_cls:p} GameClient={game_client:p}"
        ));
        log_line(&format!(
            "methods: Update={update_method:p} GetRandomSpreadDirection={silent_aim_method:p} set_sharedMaterial={set_shared_material:p} set_sharedMaterials={set_shared_materials:p} FindObjectsOfTypeAll={resources_find_all:p} get_position={transform_get_position:p} Linecast={physics_linecast:p}"
        ));
        log_line(&format!(
            "renderer System.Type={renderer_type:p} ({})",
            object_class_name(renderer_type)
        ));
        Ok(Chams {
            api,
            player_root,
            update_method,
            silent_aim_method,
            renderer_type,
            _renderer_type_handle: renderer_type_handle,
            set_shared_material,
            get_shared_materials,
            set_shared_materials,
            resources_find_all,
            bounds_getter,
            smr_get_bones,
            comp_get_transform,
            comp_get_game_object,
            go_get_layer,
            transform_get_position,
            transform_get_forward,
            transform_get_right,
            transform_get_up,
            transform_get_name,
            all_renderers: Vec::new(),
            renderers_array_handle: std::ptr::null_mut(),
            old_renderers_array_handle: std::ptr::null_mut(),
            actor_renderers: HashMap::new(),
            renderer_layers: HashMap::new(),
            bone_roles: HashMap::new(),
            creation_data_cls,
            mode_system_cls,
            score_system_cls,
            scoreboard_classes,
            team_scoreboard: std::ptr::null_mut(),
            team_scan_tick: 0,
            team_type_cache: HashMap::new(),
            team_type_handles: Vec::new(),
            last_xp_mult: None,
            last_lobby_rules: None,
            last_gravity_tick: 0,
            gravity_active: false,
            gravity_base: HashMap::new(),
            last_lobby_tick: 0,
            lobby_target_logged: false,
            lobby_active: false,
            player_sig: Vec::new(),
            last_map_tick: 0,
            physics_linecast,
            layer_to_name,
            layers_probe_done: false,
            env_mask: FALLBACK_ENV_MASK,
            first_tick_logged: false,
            hitboxes_logged: false,
            match_active: false,
            factory,
            material_enemy: std::ptr::null_mut(),
            material_visible: std::ptr::null_mut(),
            materials_ready: false,
            occluded_color: crate::materials::read_color_file(
                crate::materials::PATH_OCCLUDED_COLOR,
                crate::materials::COLOR_OCCLUDED,
            ),
            visible_color: crate::materials::read_color_file(
                crate::materials::PATH_VISIBLE_COLOR,
                crate::materials::COLOR_VISIBLE,
            ),
            cheat_toggles: crate::cheats::Toggles::default(),
            cheat_on_ads_input,
            cheat_canted_patch: None,
            smr_get_shared_mesh,
            mf_get_shared_mesh,
            go_get_component,
            mesh_filter_type,
            mesh_get_submesh_count,
            mesh_get_triangles,
            mesh_get_is_readable,
            mesh_set_indices,
            array_create_instance,
            int32_type,
            wireframe_on: false,
            wireframe_modified: HashSet::new(),
            wireframe_saved: Vec::new(),
            applied_renderers: HashMap::new(),
            original_materials: HashMap::new(),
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

    pub fn silent_aim_method(&self) -> *mut c_void {
        self.silent_aim_method
    }

    /// Main-thread frame entry point. Returns quickly; real work runs periodically.
    ///
    /// # Safety
    /// Must be called from the Unity main thread with a valid IL2CPP domain.
    pub unsafe fn on_frame(&mut self) {
        if !self.materials_ready {
            match self
                .factory
                .create_materials(self.occluded_color, self.visible_color)
            {
                Some(mats) => {
                    self.material_enemy = mats[0];
                    self.material_visible = mats[1];
                    self.materials_ready = true;
                }
                None => return,
            }
        }
        self.ticks += 1;
        if self.ticks % 30 == 1 {
            self.cheat_toggles = crate::cheats::Toggles::load();
        }
        self.apply_cheats();
        // Host-lobby applier: opt-in (control file), once a second, and it
        // reaches the live creation data through a static-anchored pointer
        // chain so it never adds an arena scan to the frame.
        self.apply_host_lobby();
        // Low-gravity host modifier: opt-in (`/tmp/cmaim_gravity`), throttled,
        // and applied to every live player's own `_gravityForce`.
        self.apply_gravity();
        self.apply_xp_multiplier();
        if self.ticks % 60 == 0 {
            self.refresh_colors();
        }
        if self.ticks % 2 == 0 {
            self.publish_camera_state();
            self.publish_players_state();
        }
        // Work roughly every 4th Update call; Update can run many times per frame.
        if self.ticks % 4 != 0 {
            return;
        }
        self.tick();
    }

    /// Swap the two stores in PlayerArming.OnAdsInput so the normal ADS input
    /// drives the canted-ADS input flag instead (and vice versa). Patching the
    /// input handler keeps press/release semantics intact.
    unsafe fn set_canted_ads_patch(&mut self, enable: bool) {
        let addr = self.cheat_on_ads_input;
        if addr == 0 {
            return;
        }
        if enable {
            if self.cheat_canted_patch.is_some() {
                return;
            }
            let mut changes: Vec<(usize, u8)> = Vec::new();
            for off in 0..0x200usize {
                let p = addr + off;
                let bytes = std::slice::from_raw_parts(p as *const u8, 7);
                if bytes == [0x40, 0x88, 0xab, 0x80, 0x05, 0x00, 0x00] {
                    // mov bpl, 0x580(rbx) -> mov bpl, 0x581(rbx)
                    changes.push((p + 3, 0x81));
                }
                if bytes == [0xc6, 0x83, 0x81, 0x05, 0x00, 0x00, 0x00] {
                    // movb $0, 0x581(rbx) -> movb $0, 0x580(rbx)
                    changes.push((p + 2, 0x80));
                }
            }
            if changes.len() != 2 {
                log_once(
                    "canted-patch-miss",
                    "OnAdsInput byte pattern not found; canted ADS toggle unavailable",
                );
                return;
            }
            let page = addr & !0xfff;
            if mprotect(page as *mut c_void, 0x1000, 7) != 0 {
                log_once(
                    "mprotect-canted-fail",
                    "mprotect failed for canted ADS patch",
                );
                return;
            }
            let mut saved = Vec::with_capacity(changes.len());
            for &(p, new_b) in &changes {
                let old_b = *(p as *const u8);
                saved.push((p, old_b));
                std::ptr::write_volatile(p as *mut u8, new_b);
            }
            let _ = mprotect(page as *mut c_void, 0x1000, 5);
            self.cheat_canted_patch = Some(saved);
            log_line("cheat patch canted ADS: OnAdsInput -> canted input");
        } else if let Some(saved) = self.cheat_canted_patch.take() {
            let page = addr & !0xfff;
            if mprotect(page as *mut c_void, 0x1000, 7) == 0 {
                for (p, old_b) in saved {
                    std::ptr::write_volatile(p as *mut u8, old_b);
                }
                let _ = mprotect(page as *mut c_void, 0x1000, 5);
                log_line("cheat unpatch canted ADS: regular ADS restored");
            }
        }
    }

    /// Create a managed System.Int32[] via Array.CreateInstance(typeof(int), len).
    unsafe fn new_int_array(&self, len: usize) -> Option<*mut c_void> {
        if self.array_create_instance.is_null() || self.int32_type.is_null() {
            return None;
        }
        let mut n = len as i32;
        let mut params = [self.int32_type, &mut n as *mut i32 as *mut c_void];
        let (ret, exc) = self.api.invoke(
            self.array_create_instance,
            std::ptr::null_mut(),
            &mut params,
        );
        if !exc.is_null() || ret.is_null() {
            return None;
        }
        Some(ret)
    }

    unsafe fn set_mesh_indices(
        &self,
        mesh: *mut c_void,
        arr: *mut c_void,
        topology: i32,
        sub: i32,
    ) -> bool {
        if self.mesh_set_indices.is_null() || mesh.is_null() || arr.is_null() {
            return false;
        }
        let mut topo = topology;
        let mut submesh = sub;
        let mut params = [
            arr,
            &mut topo as *mut i32 as *mut c_void,
            &mut submesh as *mut i32 as *mut c_void,
        ];
        let (_, exc) = self.api.invoke(self.mesh_set_indices, mesh, &mut params);
        exc.is_null()
    }

    /// Convert mapped player SkinnedMeshRenderer shared meshes to Line topology,
    /// turning the CHAMS fill into a colored triangle wireframe.
    unsafe fn wireframe_enable(&mut self) {
        if self.smr_get_shared_mesh.is_null()
            || self.mesh_get_submesh_count.is_null()
            || self.mesh_get_triangles.is_null()
            || self.mesh_set_indices.is_null()
            || self.array_create_instance.is_null()
            || self.int32_type.is_null()
        {
            crate::log::log_once(
                "wireframe-methods-missing",
                "wireframe unavailable: Mesh/SkinnedMeshRenderer/Array methods missing",
            );
            return;
        }
        let renderers: Vec<*mut c_void> = self
            .actor_renderers
            .values()
            .flat_map(|v| v.iter().copied())
            .collect();
        let mut seen_types = 0usize;
        let mut checked = 0usize;
        let mut converted_now = 0usize;
        let mut failed_set = 0usize;
        let mut skipped_seen = 0usize;
        let mut skipped_mesh = 0usize;
        let mut skipped_tris = 0usize;
        let mut skipped_unreadable = 0usize;
        for r in renderers {
            if r.is_null() || !is_alive(r) {
                continue;
            }
            checked += 1;
            let cls = object_class_name(r);
            if seen_types < 4 {
                crate::log::log_once(
                    &format!("wire-cls-{seen_types}"),
                    &format!("wireframe renderer class: {cls}"),
                );
                seen_types += 1;
            }
            let mesh = if cls.contains("SkinnedMeshRenderer") {
                self.invoke0(self.smr_get_shared_mesh, r)
            } else if !self.go_get_component.is_null()
                && !self.mf_get_shared_mesh.is_null()
                && !self.mesh_filter_type.is_null()
            {
                let go = self.invoke0(self.comp_get_game_object, r);
                if go.is_null() {
                    continue;
                }
                let mut params = [self.mesh_filter_type];
                let (mf, exc) = self.api.invoke(self.go_get_component, go, &mut params);
                if !exc.is_null() || mf.is_null() {
                    continue;
                }
                self.invoke0(self.mf_get_shared_mesh, mf)
            } else {
                continue;
            };
            if mesh.is_null() {
                skipped_mesh += 1;
                continue;
            }
            if self.wireframe_modified.contains(&(mesh as usize)) {
                skipped_seen += 1;
                continue;
            }
            let cnt_ret = self.invoke0(self.mesh_get_submesh_count, mesh);
            if cnt_ret.is_null() {
                continue;
            }
            let count = *((cnt_ret as *const u8).add(0x10) as *const i32);
            if !(1..=16).contains(&count) {
                continue;
            }
            // Unity gates Mesh.GetTriangles and Mesh.SetIndices on
            // `isReadable` (internal `canAccess`): GetTriangles returns
            // Array.Empty<int>() and SetIndices silently no-ops when the mesh
            // has Read/Write disabled in its import settings. Player body
            // meshes are non-readable in this build, so count them honestly
            // instead of attempting a conversion that cannot succeed.
            if !self.mesh_get_is_readable.is_null() {
                let b = self.invoke0(self.mesh_get_is_readable, mesh);
                if !b.is_null() && *((b as *const u8).add(0x10)) == 0 {
                    skipped_unreadable += 1;
                    continue;
                }
            }
            let mut converted = false;
            for sub in 0..count {
                let mut s_arg = sub;
                let mut params = [&mut s_arg as *mut i32 as *mut c_void];
                let (tri, exc) = self.api.invoke(self.mesh_get_triangles, mesh, &mut params);
                if !exc.is_null() || tri.is_null() {
                    continue;
                }
                let len = *((tri as *const u8).add(0x18) as *const i32);
                if len < 3 || len % 3 != 0 || len > 2_000_000 {
                    skipped_tris += 1;
                    continue;
                }
                let Some(lines) = self.new_int_array(len as usize * 2) else {
                    crate::log::log_once(
                        "wireframe-array-fail",
                        "wireframe: Array.CreateInstance(int[]) failed",
                    );
                    continue;
                };
                let src = std::slice::from_raw_parts(
                    (tri as *const u8).add(0x20) as *const i32,
                    len as usize,
                );
                let line_indices = triangles_to_line_indices(src);
                let dst = (lines as *mut u8).add(0x20) as *mut i32;
                std::ptr::copy_nonoverlapping(line_indices.as_ptr(), dst, line_indices.len());
                if self.set_mesh_indices(mesh, lines, MESH_TOPOLOGY_LINES, sub) {
                    let handle = (self.api.gchandle_new)(tri, 0);
                    self.wireframe_saved.push((mesh, sub, tri, handle));
                    converted = true;
                    converted_now += 1;
                } else {
                    failed_set += 1;
                }
            }
            if converted {
                self.wireframe_modified.insert(mesh as usize);
            }
        }
        if converted_now > 0 || (checked > 0 && self.ticks % 300 == 0) {
            log_line(&format!(
                "wireframe pass: renderers={checked} converted_now={converted_now} total_saved={} failed_set={failed_set} skipped(mesh={skipped_mesh},unreadable={skipped_unreadable},seen={skipped_seen},tris={skipped_tris})",
                self.wireframe_saved.len()
            ));
        }
        if !self.wireframe_saved.is_empty() {
            crate::log::log_once(
                "wireframe-log",
                &format!(
                    "chams wireframe enabled: {} mesh submeshes converted",
                    self.wireframe_saved.len()
                ),
            );
        } else if checked > 0 {
            crate::log::log_once(
                "wireframe-none",
                &format!(
                    "chams wireframe: no convertible mesh (renderers={checked}, unreadable={skipped_unreadable}); player meshes need Read/Write enabled"
                ),
            );
        }
    }

    unsafe fn wireframe_disable(&mut self) {
        let saved = std::mem::take(&mut self.wireframe_saved);
        for (mesh, sub, orig, handle) in saved {
            if !mesh.is_null() && !orig.is_null() {
                let _ = self.set_mesh_indices(mesh, orig, MESH_TOPOLOGY_TRIANGLES, sub);
            }
            if !handle.is_null() {
                (self.api.gchandle_free)(handle);
            }
        }
        self.wireframe_modified.clear();
    }

    /// Run the host-lobby applier about once a second (Update ticks).
    ///
    /// Opt-in: nothing happens unless the control file
    /// [`crate::lobby::CONTROL_PATH`] exists. The live creation data is reached
    /// through a pointer chain, never an arena scan, because a full scan in the
    /// lobby is exactly the stall the lag fix removed.
    /// The live `GameModeSystemCreationData` for the current session.
    ///
    /// Anchored on the `BaseGameModeSystem` static `Ref` (the live mode
    /// system), then `_creationData` at +0x50 — a handful of reads, never a
    /// scan. The candidate is klass-checked against the resolved
    /// `GameModeSystemCreationData` class before any byte is written.
    unsafe fn find_creation_data(&self) -> Option<*mut c_void> {
        if self.mode_system_cls.is_null() || self.creation_data_cls.is_null() {
            return None;
        }
        let statics = *((self.mode_system_cls as *const u8).add(OFF_CLASS_STATIC_FIELDS)
            as *const *mut c_void);
        if statics.is_null() {
            return None;
        }
        let mode_system = *(statics.add(OFF_MODE_SYSTEM_STATIC_REF) as *const *mut c_void);
        if mode_system.is_null() || !is_alive(mode_system) {
            return None;
        }
        let creation =
            *((mode_system as *const u8).add(OFF_MODE_SYSTEM_CREATION_DATA) as *const *mut c_void);
        if creation.is_null() || !is_alive(creation) {
            return None;
        }
        let klass = *(creation as *const *mut c_void);
        if klass != self.creation_data_cls {
            return None;
        }
        Some(creation)
    }

    unsafe fn apply_host_lobby(&mut self) {
        if self.creation_data_cls.is_null() || self.mode_system_cls.is_null() {
            return;
        }
        let enabled = std::path::Path::new(crate::lobby::CONTROL_PATH).exists();
        if !enabled {
            if self.lobby_active {
                self.lobby_active = false;
                self.last_lobby_rules = None;
                log_line("host lobby: control file removed, rules no longer applied");
            }
            return;
        }
        if self.last_lobby_tick != 0
            && self.ticks.saturating_sub(self.last_lobby_tick) < LOBBY_APPLY_INTERVAL
        {
            return;
        }
        self.last_lobby_tick = self.ticks;
        let text = std::fs::read_to_string(crate::lobby::CONTROL_PATH).unwrap_or_default();
        let mut rules = crate::lobby::LobbyRules::parse(&text);
        // The in-game XP page's BOT DIFFICULTY row wins over the control file's
        // `bot_difficulty`, so the GUI value is the one that reaches the game.
        if let Some(d) = crate::cheats::read_bot_difficulty() {
            rules.bots_difficulty = d;
        }
        self.lobby_active = true;
        let Some(target) = self.find_creation_data() else {
            log_once(
                "lobby-no-target",
                "host lobby: no live GameModeSystemCreationData yet (waiting for a match)",
            );
            return;
        };
        // SAFETY: `target` was klass-checked against `creation_data_cls`.
        let raw = std::slice::from_raw_parts(target as *const u8, crate::lobby::SNAPSHOT_LEN);
        let Some(live) = crate::lobby::LobbySnapshot::from_bytes(raw) else {
            return;
        };
        if !self.lobby_target_logged {
            self.lobby_target_logged = true;
            log_line(&format!(
                "host lobby: creation data at {target:p} max_players={} duration={} bots={} difficulty={} x{}",
                live.max_players,
                live.match_duration,
                !live.disable_bot,
                live.bots_difficulty,
                live.score_multiplier
            ));
        }
        // Host-only restricts humans, never the bot population: warn loudly if
        // a rule set would stop bots from fighting (bots off or cap too small).
        if !rules.bots_can_fight() {
            log_once(
                "lobby-bots-off",
                "host lobby: rules leave bots unable to fight (bots=off); the lobby will not be a bot match",
            );
        }
        let writes = rules.writes(&live);
        if writes.is_empty() {
            if self.last_lobby_rules.as_deref() != Some(text.as_str()) {
                self.last_lobby_rules = Some(text.clone());
                log_line("host lobby: live match rules already match the control file");
            }
            return;
        }
        for w in &writes {
            std::ptr::copy_nonoverlapping(
                w.value.to_bytes().as_ptr(),
                (target as *mut u8).add(w.offset),
                w.value.to_bytes().len(),
            );
            log_line(&format!("host lobby: wrote {}", w.describe()));
        }
        self.last_lobby_rules = Some(text);
        // Read back so the log records what actually landed in memory.
        let after_raw = std::slice::from_raw_parts(target as *const u8, crate::lobby::SNAPSHOT_LEN);
        if let Some(after) = crate::lobby::LobbySnapshot::from_bytes(after_raw) {
            if !after.is_plausible() {
                log_once(
                    "lobby-implausible-after",
                    "host lobby: read-back after write looks implausible (fields may be stale)",
                );
            }
            log_line(&format!(
                "host lobby: read-back max_players={} duration={} bots={} difficulty={} x{}",
                after.max_players,
                after.match_duration,
                !after.disable_bot,
                after.bots_difficulty,
                after.score_multiplier
            ));
        }
    }

    /// Apply the low-gravity host modifier from `/tmp/cmaim_gravity`.
    ///
    /// Gravity is NOT a creation-data field (its fields stop at
    /// `ForcedLethalWeapon` +0x4c): the only per-player knob is
    /// `PlayerMovement._gravityForce` (+0xc8), reachable from
    /// `PlayerRoot._playerMovement` (+0xb0). Every live player's movement is
    /// walked through `PlayerRoot.AllPlayers`, so host and bots share the
    /// modifier and a low-gravity lobby plays the same for everyone.
    ///
    /// The factor is applied to the game's OWN value, captured the first time a
    /// movement object is seen and kept in `gravity_base`, so a repeated apply
    /// pass can never compound (0.35 of 0.35 of ...). The capture is dropped
    /// when the control file goes away, so turning the modifier off leaves the
    /// game's original value behind.
    unsafe fn apply_gravity(&mut self) {
        let enabled = std::path::Path::new(crate::gravity::CONTROL_PATH).exists();
        if !enabled {
            if self.gravity_active {
                self.gravity_active = false;
                self.gravity_base.clear();
                log_line("gravity: control file removed, modifier no longer applied");
            }
            return;
        }
        if self.last_gravity_tick != 0
            && self.ticks.saturating_sub(self.last_gravity_tick) < LOBBY_APPLY_INTERVAL
        {
            return;
        }
        self.last_gravity_tick = self.ticks;
        let text = std::fs::read_to_string(crate::gravity::CONTROL_PATH).unwrap_or_default();
        let rules = crate::gravity::GravityRules::parse(&text);
        if rules.is_noop() {
            log_once(
                "gravity-noop",
                "gravity: control file present but factor is 1.0, nothing is written",
            );
            return;
        }
        self.gravity_active = true;
        let players = self.read_players();
        let mut written = 0usize;
        for p in players {
            let movement = *((p as *const u8).add(OFF_PLAYER_MOVEMENT) as *const *mut c_void);
            if movement.is_null() || !is_alive(movement) {
                continue;
            }
            let key = movement as usize;
            // The game's own value: captured once per movement object, before
            // our first write, so the factor never compounds.
            let current = *((movement as *const u8).add(OFF_MOVEMENT_GRAVITY) as *const f32);
            let base = match self.gravity_base.get(&key) {
                Some(&b) => b,
                None => {
                    if !current.is_finite() || current <= 0.0 {
                        continue;
                    }
                    self.gravity_base.insert(key, current);
                    current
                }
            };
            let Some(want) = rules.scaled_gravity(base) else {
                continue;
            };
            if (current - want).abs() <= 1e-6 {
                continue;
            }
            std::ptr::write_volatile(
                (movement as *mut u8).add(OFF_MOVEMENT_GRAVITY) as *mut f32,
                want,
            );
            written += 1;
        }
        if written > 0 {
            log_once(
                "gravity-applied",
                &format!(
                    "gravity: wrote _gravityForce for {written} player movement(s) (factor {:.3})",
                    rules.gravity_factor
                ),
            );
        }
    }

    /// Apply the XP (score) multiplier from the in-game menu.
    ///
    /// Reads the two control files written by the XP menu page
    /// (`/tmp/cmaim_xp_mult_enabled`, `/tmp/cmaim_xp_mult`) and writes the live
    /// `DistributePlayerScoreSystem._scoreMultiplier` (+0x18, f32) on the
    /// instance belonging to the current mode system.
    ///
    /// The instance is allocated per match, so it is re-resolved every pass:
    /// `BaseGameModeSystem` +0xB8 -> static `Ref` (+0x0) -> live `<mode>GameModeSystem`
    /// -> `_playerScoreSystem` (+0x68), with a klass check on the score system
    /// and a cross-check that its `_gameModeSystem` (+0x10) equals `Ref`.
    unsafe fn apply_xp_multiplier(&mut self) {
        if self.mode_system_cls.is_null() || self.score_system_cls.is_null() {
            return;
        }
        let want = if self.cheat_toggles.xp_mult_enabled {
            self.cheat_toggles.xp_mult
        } else {
            1.0
        };
        let Some(system) = self.find_live_score_system() else {
            return;
        };
        let current = *(system.add(OFF_SCORE_SYSTEM_MULT) as *const f32);
        // Only touch memory when the value actually differs (and only log then):
        // this runs every apply pass, and the lobby loop is where lag came from.
        if (current - want).abs() <= 1e-6 {
            return;
        }
        std::ptr::write_volatile(system.add(OFF_SCORE_SYSTEM_MULT) as *mut f32, want);
        let after = *(system.add(OFF_SCORE_SYSTEM_MULT) as *const f32);
        self.last_xp_mult = Some((system as usize, after));
        log_line(&format!(
            "xp multiplier: wrote _scoreMultiplier@0x18 <- {want} (was {current}) on {system:p} -> read-back {after}"
        ));
    }

    /// Resolve the live `DistributePlayerScoreSystem` through the static chain.
    ///
    /// Returns `None` when there is no live match (the static `Ref` is null in
    /// the menu) or when the candidate fails its klass/identity checks, so a
    /// stale or unrelated object can never be written.
    unsafe fn find_live_score_system(&self) -> Option<*mut u8> {
        let statics = *((self.mode_system_cls as *const u8).add(OFF_CLASS_STATIC_FIELDS)
            as *const *mut c_void);
        if statics.is_null() {
            return None;
        }
        let mode_system = *(statics.add(OFF_MODE_SYSTEM_STATIC_REF) as *const *mut c_void);
        if mode_system.is_null() || !is_alive(mode_system) {
            return None;
        }
        let system =
            *((mode_system as *const u8).add(OFF_MODE_SYSTEM_PLAYER_SCORE) as *const *mut c_void);
        if system.is_null() || !is_alive(system) {
            return None;
        }
        // An unrelated object in that slot must not be written: both the klass
        // pointer and the back-pointer to the live mode system have to agree.
        if *(system as *const *mut c_void) != self.score_system_cls {
            return None;
        }
        let back = *(system.add(OFF_SCORE_SYSTEM_MODE) as *const *mut c_void);
        if back != mode_system {
            return None;
        }
        Some(system as *mut u8)
    }

    /// Read live toggles.
    unsafe fn apply_cheats(&mut self) {
        self.set_canted_ads_patch(self.cheat_toggles.canted_ads);
        let want_wire = self.cheat_toggles.chams_wireframe;
        if want_wire && !self.wireframe_on {
            self.wireframe_on = true;
            self.wireframe_enable();
        } else if !want_wire && self.wireframe_on {
            self.wireframe_disable();
            self.wireframe_on = false;
            crate::log::log_line("chams wireframe disabled");
        } else if want_wire && self.ticks % 30 == 0 {
            self.wireframe_enable();
        }
    }

    /// Re-read color override files and update the live materials in place.
    unsafe fn refresh_colors(&mut self) {
        if !self.materials_ready {
            return;
        }
        let occ = crate::materials::read_color_file(
            crate::materials::PATH_OCCLUDED_COLOR,
            crate::materials::COLOR_OCCLUDED,
        );
        if occ != self.occluded_color {
            self.occluded_color = occ;
            self.factory.set_material_color(self.material_enemy, occ);
            log_line(&format!(
                "color update: occluded=({:.2},{:.2},{:.2})",
                occ[0], occ[1], occ[2]
            ));
        }
        let vis = crate::materials::read_color_file(
            crate::materials::PATH_VISIBLE_COLOR,
            crate::materials::COLOR_VISIBLE,
        );
        if vis != self.visible_color {
            self.visible_color = vis;
            self.factory.set_material_color(self.material_visible, vis);
            log_line(&format!(
                "color update: visible=({:.2},{:.2},{:.2})",
                vis[0], vis[1], vis[2]
            ));
        }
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

    /// Assign `mat` to every material slot of a Renderer. Character models
    /// often use multi-submesh renderers; setting only `sharedMaterial` (slot 0)
    /// leaves the remaining submeshes with their original materials. We take
    /// the renderer's sharedMaterials array, overwrite every element with `mat`
    /// and set it back. Falls back to `set_sharedMaterial` if unavailable.
    unsafe fn apply_material(&mut self, renderer: *mut c_void, mat: *mut c_void) {
        if !self.get_shared_materials.is_null() && !self.set_shared_materials.is_null() {
            let arr = self.invoke0(self.get_shared_materials, renderer);
            if !arr.is_null() {
                let len = *((arr as *const u8).add(0x18) as *const i32);
                if len > 0 && len <= 64 {
                    let key = renderer as usize;
                    if let Entry::Vacant(e) = self.original_materials.entry(key) {
                        // Root each original Material wrapper while we store its
                        // raw pointer; the array we are about to mutate cannot be
                        // used as the root itself.
                        let mut orig = Vec::with_capacity(len as usize);
                        let mut handles = Vec::new();
                        for i in 0..len as usize {
                            let p = *((arr as *const u8).add(0x20 + i * 8) as *const *mut c_void);
                            if !p.is_null() {
                                let h = (self.api.gchandle_new)(p, 0);
                                if !h.is_null() {
                                    handles.push(h);
                                    orig.push(p);
                                    continue;
                                }
                            }
                            orig.push(std::ptr::null_mut());
                        }
                        e.insert((orig, handles));
                    }
                    for i in 0..len as usize {
                        *((arr as *mut u8).add(0x20 + i * 8) as *mut *mut c_void) = mat;
                    }
                    let _ = self.invoke1(self.set_shared_materials, renderer, arr);
                    log_once(
                        &format!("slots-{len}"),
                        &format!("renderer material slots: n={len} (all assigned)"),
                    );
                    return;
                }
            }
        }
        let _ = self.invoke1(self.set_shared_material, renderer, mat);
    }

    unsafe fn free_gc_handles(&self, handles: &[*mut c_void]) {
        for &h in handles {
            if !h.is_null() {
                (self.api.gchandle_free)(h);
            }
        }
    }

    /// Put a renderer's original shared materials back (when its owner dies or
    /// is no longer mapped) and forget it from the colouring state.
    unsafe fn restore_material(&mut self, renderer: *mut c_void) {
        let key = renderer as usize;
        self.applied_renderers.remove(&key);
        let Some((originals, handles)) = self.original_materials.remove(&key) else {
            return;
        };
        if !is_alive(renderer)
            || self.get_shared_materials.is_null()
            || self.set_shared_materials.is_null()
        {
            self.free_gc_handles(&handles);
            return;
        }
        let arr = self.invoke0(self.get_shared_materials, renderer);
        if arr.is_null() {
            self.free_gc_handles(&handles);
            return;
        }
        let len = *((arr as *const u8).add(0x18) as *const i32);
        if !(1..=64).contains(&len) {
            self.free_gc_handles(&handles);
            return;
        }
        let mut changed = false;
        for i in 0..len as usize {
            let Some(orig) = originals.get(i) else {
                continue;
            };
            let slot = (arr as *mut u8).add(0x20 + i * 8) as *mut *mut c_void;
            let current = *slot;
            // Only undo our own assignment; never overwrite materials the game
            // swapped in after us, and never restore a destroyed original.
            let ours = current == self.material_enemy || current == self.material_visible;
            if ours && !orig.is_null() && is_alive(*orig) {
                *slot = *orig;
                changed = true;
            }
        }
        if changed {
            let _ = self.invoke1(self.set_shared_materials, renderer, arr);
        }
        self.free_gc_handles(&handles);
    }

    /// Restore every renderer that still carries a CHAMS material.
    unsafe fn restore_all_colored(&mut self) {
        let keys: HashSet<usize> = self
            .applied_renderers
            .keys()
            .chain(self.original_materials.keys())
            .copied()
            .collect();
        for k in keys {
            self.restore_material(k as *mut c_void);
        }
        self.original_materials.clear();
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

    /// Snapshot all loaded Renderer components on actor layers. The returned
    /// managed `Renderer[]` is GC-rooted so its wrapper pointers stay valid
    /// until the next refresh; the previous array stays rooted until mapping
    /// restores any stale renderers and finishes (`map_actor_renderers`).
    /// The visible third-person character/weapon meshes are NOT children of
    /// PlayerRoot's GameObject, so they are discovered from the scene instead.
    unsafe fn refresh_scene_renderers(&mut self) {
        let mut params = [self.renderer_type];
        let (arr, exc) =
            self.api
                .invoke(self.resources_find_all, std::ptr::null_mut(), &mut params);
        if !exc.is_null() || arr.is_null() {
            log_once(
                "findall-exc",
                "Resources.FindObjectsOfTypeAll(Renderer) failed",
            );
            return;
        }
        let len = *((arr as *const u8).add(0x18) as *const i32);
        if !(0..=50_000).contains(&len) {
            return;
        }
        let new_handle = (self.api.gchandle_new)(arr, 0);
        if new_handle.is_null() {
            log_once("root-renderers-arr", "failed to root Renderer[] array");
            return;
        }
        let mut new_renderers = Vec::new();
        let mut new_layers: HashMap<usize, i32> = HashMap::new();
        for i in 0..len as usize {
            let r = *((arr as *const u8).add(0x20 + i * 8) as *const *mut c_void);
            if r.is_null() || !is_alive(r) {
                continue;
            }
            // Only live character/actor layers (see `is_actor_layer`). World
            // geometry is on Default (0) and would otherwise fill the screen
            // when near a player.
            let go = self.invoke0(self.comp_get_game_object, r);
            if go.is_null() {
                continue;
            }
            let lb = self.invoke0(self.go_get_layer, go);
            if lb.is_null() {
                continue;
            }
            let layer = *((lb as *const u8).add(0x10) as *const i32);
            if !is_actor_layer(layer) {
                continue;
            }
            new_layers.insert(r as usize, layer);
            new_renderers.push(r);
        }
        self.renderer_layers = new_layers;
        if !self.old_renderers_array_handle.is_null() {
            (self.api.gchandle_free)(self.old_renderers_array_handle);
        }
        self.old_renderers_array_handle = self.renderers_array_handle;
        self.renderers_array_handle = new_handle;
        self.all_renderers = new_renderers;
    }

    /// Map visible renderer objects to PlayerRoots by world position. A
    /// renderer belongs to the nearest player within 1.8 m horizontally /
    /// 2.8 m vertically (dead players get a wider 2.8 m / 3.4 m capture radius
    /// so their corpse stays theirs). Only renderers owned by a live player are
    /// returned for colouring; anything owned by a dead player is ignored.
    unsafe fn map_actor_renderers(&mut self, players: &[*mut c_void]) {
        let mut positions: Vec<Option<[f32; 3]>> = Vec::with_capacity(players.len());
        let mut alive: Vec<bool> = Vec::with_capacity(players.len());
        for &p in players {
            positions.push(
                self.player_transform_position(p)
                    .or_else(|| self.player_position(p)),
            );
            alive.push(self.player_alive(p));
        }
        let current_set: HashSet<usize> = self.all_renderers.iter().map(|&r| r as usize).collect();
        let mut new_map: HashMap<usize, Vec<*mut c_void>> = HashMap::new();
        let mut mapped_new: HashSet<usize> = HashSet::new();
        for &r in &self.all_renderers {
            if !is_alive(r) {
                continue;
            }
            let tr = self.invoke0(self.comp_get_transform, r);
            if tr.is_null() {
                continue;
            }
            let pb = self.invoke0(self.transform_get_position, tr);
            if pb.is_null() {
                continue;
            }
            let mut rp = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (pb as *const u8).add(0x10),
                rp.as_mut_ptr() as *mut u8,
                12,
            );
            if !rp.iter().all(|v| v.is_finite()) {
                continue;
            }
            let mut best: Option<usize> = None;
            let mut best_d = f32::MAX;
            for (i, ppos) in positions.iter().enumerate() {
                // Ignore players that have not spawned at the origin yet.
                let Some(ppos) = ppos else { continue };
                if ppos.iter().all(|v| *v == 0.0) {
                    continue;
                }
                let (h_lim, v_lim) = if alive[i] {
                    (1.8f32, 2.8f32)
                } else {
                    (2.8f32, 3.4f32)
                };
                let dx = rp[0] - ppos[0];
                let dz = rp[2] - ppos[2];
                let dy = rp[1] - ppos[1];
                let hd = (dx * dx + dz * dz).sqrt();
                if hd < h_lim && dy.abs() < v_lim {
                    let d = hd * hd + dy * dy;
                    if d < best_d {
                        best_d = d;
                        best = Some(i);
                    }
                }
            }
            if let Some(i) = best {
                // Dead players' bodies/ragdolls are never coloured.
                if alive[i] {
                    new_map.entry(players[i] as usize).or_default().push(r);
                    mapped_new.insert(r as usize);
                }
            }
        }
        // Preserve previously mapped renderers for owners that are still alive
        // if a transient position glitch omitted them from this snapshot; this
        // prevents whole-player CHAMS from disappearing during remaps. Dead or
        // removed owners get their original materials back.
        let old_map = std::mem::take(&mut self.actor_renderers);
        let alive_by_player: HashMap<usize, bool> = players
            .iter()
            .enumerate()
            .map(|(i, p)| (*p as usize, alive[i]))
            .collect();
        for (owner, old_renderers) in old_map {
            let owner_alive = alive_by_player.get(&owner).copied().unwrap_or(false);
            for r in old_renderers {
                let key = r as usize;
                if mapped_new.contains(&key) {
                    continue;
                }
                if owner_alive && current_set.contains(&key) && is_alive(r) {
                    new_map.entry(owner).or_default().push(r);
                    mapped_new.insert(key);
                } else {
                    self.restore_material(r);
                }
            }
        }
        self.actor_renderers = new_map;
        // Anything previously coloured that is no longer mapped (dead owner,
        // destroyed renderer, despawned actor) gets its original materials back.
        let stale: Vec<usize> = self
            .original_materials
            .keys()
            .copied()
            .filter(|k| !mapped_new.contains(k))
            .collect();
        for k in stale {
            self.restore_material(k as *mut c_void);
        }
        let counts: Vec<String> = players
            .iter()
            .enumerate()
            .map(|(i, p)| {
                format!(
                    "{i}:{}",
                    self.actor_renderers
                        .get(&(*p as usize))
                        .map(|v| v.len())
                        .unwrap_or(0)
                )
            })
            .collect();
        log_line(&format!(
            "mapped renderers: scene={} players=[{}]",
            self.all_renderers.len(),
            counts.join(" ")
        ));
        // Old snapshot is no longer needed once stale renderers are restored.
        if !self.old_renderers_array_handle.is_null() {
            (self.api.gchandle_free)(self.old_renderers_array_handle);
            self.old_renderers_array_handle = std::ptr::null_mut();
        }
    }

    /// Read the real render Camera transform: (position, forward, up, right) and FOV.
    unsafe fn render_camera_pose(&self, local: *mut c_void) -> Option<CameraPose> {
        if local.is_null() {
            return None;
        }
        let ctrl = *((local as *const u8).add(OFF_PLAYER_CAMERA_CONTROLLER) as *const *mut c_void);
        if ctrl.is_null() {
            return None;
        }
        let rcam = *((ctrl as *const u8).add(OFF_CAMERA_RENDER_CAMERA) as *const *mut c_void);
        if rcam.is_null() {
            return None;
        }
        let tr = self.invoke0(self.comp_get_transform, rcam);
        if tr.is_null() {
            return None;
        }
        let read_box = |boxed: *mut c_void| -> Option<[f32; 3]> {
            if boxed.is_null() {
                return None;
            }
            let mut v = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (boxed as *const u8).add(0x10),
                v.as_mut_ptr() as *mut u8,
                12,
            );
            if v.iter().all(|x| x.is_finite()) {
                Some(v)
            } else {
                None
            }
        };
        let p = read_box(self.invoke0(self.transform_get_position, tr))?;
        let mut fwd = read_box(self.invoke0(self.transform_get_forward, tr));
        let mut up = read_box(self.invoke0(self.transform_get_up, tr));
        let mut right = read_box(self.invoke0(self.transform_get_right, tr));
        if fwd.is_none() || up.is_none() || right.is_none() {
            let mut rot = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (ctrl as *const u8).add(OFF_CAMERA_WORLD_ROT),
                rot.as_mut_ptr() as *mut u8,
                12,
            );
            let yaw = rot[1].to_radians();
            let pitch = rot[0].to_radians();
            let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
            fwd = Some([sy * cp, -sp, cy * cp]);
            up = Some([sy * sp, cp, cy * sp]);
            right = Some([cy, 0.0, -sy]);
        }
        let fov = *((ctrl as *const u8).add(OFF_CAMERA_FOV) as *const f32);
        Some((
            p,
            fwd.unwrap(),
            up.unwrap(),
            right.unwrap(),
            if (10.0..=170.0).contains(&fov) {
                fov
            } else {
                60.0
            },
        ))
    }

    /// World position of the real render camera (used for visibility linecasts).
    unsafe fn camera_position(&self, local: *mut c_void) -> Option<[f32; 3]> {
        self.render_camera_pose(local).map(|x| x.0)
    }

    /// Publish actual per-player transforms (and local/alive flags) for the
    /// external ESP/aimbot helper. Written atomically to
    /// /tmp/cm_players_state.txt on the main thread.
    unsafe fn publish_players_state(&mut self) {
        let players = self.read_players();
        let local = self.local_player();
        let mut body = String::new();
        for p in players {
            if let Some(pos) = self.player_transform_position(p) {
                body.push_str(&format!(
                    "player {:x} {:.4} {:.4} {:.4} {} {}\n",
                    p as usize,
                    pos[0],
                    pos[1],
                    pos[2],
                    if p == local { 1 } else { 0 },
                    if self.player_alive(p) { 1 } else { 0 }
                ));
            }
        }
        let tmp = "/tmp/cm_players_state.tmp";
        let dst = "/tmp/cm_players_state.txt";
        if std::fs::write(tmp, body).is_ok() {
            let _ = std::fs::rename(tmp, dst);
        }
        if self.ticks % 10 == 0 {
            self.publish_player_bounds();
        }
        // Team ids are folded into the bounds publish below (one file read per
        // frame for cmaim), so there is no separate team publish here.
    }

    /// Render the `team <hex root> <1|2>` lines for one publish.
    ///
    /// `team_of` maps a `NetPlayerData*` (as `usize`) to the scoreboard list it
    /// was found in (`TEAM_A`/`TEAM_B`), and `players` are the live
    /// `(PlayerRoot, PlayerRoot._cachedPlayerData)` pairs. Ids are re-anchored
    /// on the LOCAL player so the external helper can compare directly whichever
    /// list the game happened to put us in; a player whose team is unknown, or
    /// an unknown local team, publishes nothing (the filter then skips nobody).
    fn team_lines(
        team_of: &HashMap<usize, u8>,
        local_cached: usize,
        players: &[(usize, usize)],
    ) -> String {
        let local_team = team_of.get(&local_cached).copied().unwrap_or(0);
        if local_team == 0 {
            return String::new();
        }
        let mut out = String::new();
        for &(root, cached) in players {
            let Some(&t) = team_of.get(&cached) else {
                continue;
            };
            let id = if t == local_team { TEAM_A } else { TEAM_B };
            out.push_str(&format!("team {root:x} {id}\n"));
        }
        out
    }

    /// Publish each live player's team id, read from the ACTIVE SCOREBOARD.
    ///
    /// The team source is the scoreboard's per-team `List<NetPlayerData>` (see
    /// docs/FINDINGS.md § Team); `PlayerRoot._cachedPlayerData` identifies which
    /// list a player is in. PlayerAI._myTeam is NOT usable (reads 0 live).
    ///
    /// The scoreboards are UI objects, not reachable from a static, so they are
    /// discovered with `Resources.FindObjectsOfTypeAll(type)` — the same call
    /// that already finds the character renderers. Only a board whose two team
    /// lists are both populated and plausible is accepted, so a disabled/empty
    /// board can never publish a bogus team.
    ///
    /// Returns `team <hex root> <1|2>` lines (`1` = the local player's team,
    /// `2` = the other team) for the caller to append to the
    /// `/tmp/cm_player_bounds.txt` publish — one file per frame, never a second
    /// per-frame read. Players not on either list are omitted, and an FFA/menu
    /// match yields an empty string, so the aimbot filters nobody.
    unsafe fn publish_player_teams(&mut self) -> String {
        let players = self.read_players();
        let local = self.local_player();
        let body = if players.is_empty() {
            String::new()
        } else {
            let mut team_of: HashMap<usize, u8> = HashMap::new();
            // Discover the live scoreboard only when the cached one is gone,
            // and at most once every TEAM_SCAN_INTERVAL ticks: a
            // FindObjectsOfTypeAll scan is not something to run every publish.
            if self.team_scoreboard.is_null()
                || !is_alive(self.team_scoreboard)
                || self.ticks.saturating_sub(self.team_scan_tick) >= TEAM_SCAN_INTERVAL
            {
                self.team_scoreboard = self.find_live_scoreboard();
                self.team_scan_tick = self.ticks;
            }
            if !self.team_scoreboard.is_null() {
                let sb = self.team_scoreboard;
                let a = *((sb as *const u8).add(OFF_SCOREBOARD_TEAM_A) as *const *mut c_void);
                let b = *((sb as *const u8).add(OFF_SCOREBOARD_TEAM_B) as *const *mut c_void);
                for (list, id) in [(a, TEAM_A), (b, TEAM_B)] {
                    if list.is_null() {
                        continue;
                    }
                    for p in self.read_collection(list) {
                        team_of.insert(p as usize, id);
                    }
                }
            }
            if team_of.is_empty() {
                String::new()
            } else {
                // `(PlayerRoot, _cachedPlayerData)` for every live player, so
                // the pure helper below never touches memory.
                let pairs: Vec<(usize, usize)> = players
                    .iter()
                    .map(|&p| {
                        let cached = self.player_cached_data(p).map(|d| d as usize).unwrap_or(0);
                        (p as usize, cached)
                    })
                    .collect();
                let local_cached = self
                    .player_cached_data(local)
                    .map(|d| d as usize)
                    .unwrap_or(0);
                Self::team_lines(&team_of, local_cached, &pairs)
            }
        };
        body
    }

    /// Find the live scoreboard: `Resources.FindObjectsOfTypeAll(type)` per
    /// resolved scoreboard class, taking the first object whose two team lists
    /// are both non-empty (that is the board a running team match bound to).
    /// Returns null during FFA/menu so no team ids are published.
    unsafe fn find_live_scoreboard(&mut self) -> *mut c_void {
        let classes = self.scoreboard_classes.clone();
        for cls in classes {
            let Some(type_obj) = self.class_type_object(cls) else {
                continue;
            };
            let mut params = [type_obj];
            let (arr, exc) =
                self.api
                    .invoke(self.resources_find_all, std::ptr::null_mut(), &mut params);
            if !exc.is_null() || arr.is_null() {
                continue;
            }
            let len = *((arr as *const u8).add(OFF_ARRAY_LEN) as *const i32);
            if !(1..=4096).contains(&len) {
                continue;
            }
            let handle = (self.api.gchandle_new)(arr, 0);
            if handle.is_null() {
                continue;
            }
            let mut found: *mut c_void = std::ptr::null_mut();
            for i in 0..len as usize {
                let sb = *((arr as *const u8).add(OFF_ARRAY_DATA + i * 8) as *const *mut c_void);
                if sb.is_null() || !is_alive(sb) {
                    continue;
                }
                // Trust the klass pointer: an unrelated object in the array
                // must not be read at scoreboard offsets.
                if *(sb as *const *mut c_void) != cls {
                    continue;
                }
                let a = *((sb as *const u8).add(OFF_SCOREBOARD_TEAM_A) as *const *mut c_void);
                let b = *((sb as *const u8).add(OFF_SCOREBOARD_TEAM_B) as *const *mut c_void);
                if a.is_null() || b.is_null() {
                    continue;
                }
                let sa = self.read_collection(a);
                let sb_list = self.read_collection(b);
                if sa.is_empty() || sb_list.is_empty() {
                    continue;
                }
                found = sb;
                break;
            }
            (self.api.gchandle_free)(handle);
            if !found.is_null() {
                return found;
            }
        }
        std::ptr::null_mut()
    }

    /// `PlayerRoot._cachedPlayerData` — the identity the scoreboard team lists
    /// hold. Null when the player has not been assigned state yet.
    unsafe fn player_cached_data(&self, p: *mut c_void) -> Option<*mut c_void> {
        if p.is_null() {
            return None;
        }
        let d = *((p as *const u8).add(OFF_PLAYER_CACHED_PLAYER_DATA) as *const *mut c_void);
        if d.is_null() || !is_alive(d) {
            None
        } else {
            Some(d)
        }
    }

    /// `Il2CppType*` Type object for a resolved class, cached per class pointer
    /// so the managed `System.Type` is created once instead of every publish.
    unsafe fn class_type_object(&mut self, klass: *mut c_void) -> Option<*mut c_void> {
        if let Some((_, t)) = self.team_type_cache.get(&(klass as usize)) {
            return Some(*t);
        }
        let t = (self.api.type_get_object)((self.api.class_get_type)(klass));
        if t.is_null() {
            return None;
        }
        let h = (self.api.gchandle_new)(t, 0);
        if h.is_null() {
            return None;
        }
        self.team_type_handles.push(h);
        self.team_type_cache.insert(klass as usize, (h, t));
        Some(t)
    }

    /// Publish each player's actual rendered body vertical bounds (world Y
    /// min/max) so the external aimbot can adapt to crouching/prone/jumping
    /// characters instead of using a fixed standing aim height.
    /// Read the live bone Transforms of a skinned character renderer and return
    /// the world positions of the bones we aim at, keyed by role.
    ///
    /// `SkinnedMeshRenderer.bones` is the runtime skeleton: each entry is the
    /// bone Transform whose `get_position()` is that bone's world position for
    /// the current animation frame. This follows crouch/prone/slide/jump,
    /// unlike `Renderer.bounds` (a cached local-space AABB that does not).
    ///
    /// Returns `None` when the renderer is not a SkinnedMeshRenderer, has no
    /// bones, or the accessors were unavailable at startup.
    unsafe fn skinned_bone_points(&mut self, renderer: *mut c_void) -> Option<BonePoints> {
        if renderer.is_null() || self.smr_get_bones.is_null() {
            return None;
        }
        // Only SkinnedMeshRenderer has bones; MeshRenderer.get_bones would be
        // a different (absent) method, so guard on the concrete class name.
        if !object_class_name(renderer).contains("SkinnedMeshRenderer") {
            return None;
        }
        let bones_arr = self.invoke0(self.smr_get_bones, renderer);
        if bones_arr.is_null() {
            return None;
        }
        let len = *((bones_arr as *const u8).add(OFF_ARRAY_LEN) as *const i32);
        if !(1..=512).contains(&len) {
            return None;
        }
        let len = len as usize;
        // Resolve the skeleton's bone names ONCE per renderer and cache the
        // indices. Calling the managed Transform.get_name for every bone on
        // every publish tick was a managed invoke per bone per player, on the
        // game's main thread; the bone order never changes for a given model.
        let key = renderer as usize;
        let cached_ok = self
            .bone_roles
            .get(&key)
            .map(|m| m.len == len)
            .unwrap_or(false);
        let roles = if cached_ok {
            self.bone_roles.get(&key).cloned().unwrap_or_default()
        } else {
            let mut roles = BoneRoleMap {
                len,
                ..Default::default()
            };
            let mut sample_names: Vec<String> = Vec::new();
            for i in 0..len {
                let bone = *((bones_arr as *const u8).add(0x20 + i * 8) as *const *mut c_void);
                if bone.is_null() || !is_alive(bone) {
                    continue;
                }
                if self.transform_get_name.is_null() {
                    break;
                }
                let s = self.invoke0(self.transform_get_name, bone);
                if s.is_null() {
                    continue;
                }
                if let Some(name) = crate::api::read_managed_string(s) {
                    if sample_names.len() < 24 {
                        sample_names.push(name.clone());
                    }
                    roles.record(i, &name);
                }
            }
            if !roles.is_humanoid() {
                crate::log::log_once(
                    "bone-unmatched-names",
                    &format!("no head bone matched; skeleton names={sample_names:?} len={len}"),
                );
            }
            self.bone_roles.insert(key, roles.clone());
            roles
        };
        let mut out = BonePoints::default();
        let mut lowest_y = f32::INFINITY;
        let mut highest_y = f32::NEG_INFINITY;
        let mut lowest_pt: Option<[f32; 3]> = None;
        let mut highest_pt: Option<[f32; 3]> = None;
        for i in 0..len {
            let bone = *((bones_arr as *const u8).add(0x20 + i * 8) as *const *mut c_void);
            if bone.is_null() || !is_alive(bone) {
                continue;
            }
            let pb = self.invoke0(self.transform_get_position, bone);
            if pb.is_null() {
                continue;
            }
            let mut p = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (pb as *const u8).add(0x10),
                p.as_mut_ptr() as *mut u8,
                12,
            );
            if !p.iter().all(|v| v.is_finite()) {
                continue;
            }
            if p[1] < lowest_y {
                lowest_pt = Some(p);
                lowest_y = p[1];
            }
            if p[1] > highest_y {
                highest_pt = Some(p);
                highest_y = p[1];
            }
            // Anatomical roles come from the cached index map, not a re-lookup.
            if roles.head == Some(i) {
                out.head = Some(p);
            } else if roles.neck == Some(i) {
                out.neck = Some(p);
            } else if roles.chest == Some(i) {
                out.chest = Some(p);
            } else if roles.hips == Some(i) {
                out.hips = Some(p);
            }
        }
        if !lowest_y.is_finite() || !highest_y.is_finite() {
            return None;
        }
        let named = roles.named;
        if named == 0 {
            crate::log::log_once(
                "bone-nonamed",
                &format!(
                    "no bones named: len={len} named={named} lowest={lowest_y} highest={highest_y}"
                ),
            );
            return None;
        }
        // Fall back to the highest/lowest real bone when no name matched, so a
        // skeleton with different naming still yields a usable point. Use the
        // real bone position, never a fabricated x/z of zero.
        if out.head.is_none() {
            out.head = highest_pt;
        }
        if out.hips.is_none() {
            out.hips = lowest_pt;
        }
        out.lowest = lowest_pt;
        // Only a humanoid-named skeleton counts; a skinned weapon has names
        // (Base_Weapon/Trigger/Barrel/Mag) but never head/neck/spine/hip.
        out.named = roles.is_humanoid();
        out.valid = true;
        Some(out)
    }

    unsafe fn publish_player_bounds(&mut self) {
        let players = self.read_players();
        let mut body = String::new();
        for p in players {
            // Clone the (small) renderer list so the bone walk below can take
            // `&mut self` to reach the bone-role cache.
            let Some(rs) = self.actor_renderers.get(&(p as usize)).cloned() else {
                continue;
            };
            let mut ymin = f32::INFINITY;
            let mut ymax = f32::NEG_INFINITY;
            let mut count = 0u32;
            let ppos = self.player_transform_position(p).unwrap_or([0.0; 3]);
            for &r in rs.iter() {
                if !is_alive(r) {
                    continue;
                }
                let layer = self
                    .renderer_layers
                    .get(&(r as usize))
                    .copied()
                    .unwrap_or(15);
                // Only character body layers (Player=14, PlayerRagdoll=15);
                // ignore weapons/obstacles/actor props that skew body height.
                if layer != 14 && layer != 15 {
                    continue;
                }
                let b = self.invoke0(self.bounds_getter, r);
                if b.is_null() {
                    continue;
                }
                let mut c = [0f32; 3];
                let mut e = [0f32; 3];
                std::ptr::copy_nonoverlapping(
                    (b as *const u8).add(0x10),
                    c.as_mut_ptr() as *mut u8,
                    12,
                );
                std::ptr::copy_nonoverlapping(
                    (b as *const u8).add(0x1c),
                    e.as_mut_ptr() as *mut u8,
                    12,
                );
                if !c.iter().all(|v| v.is_finite()) || !e.iter().all(|v| v.is_finite()) {
                    continue;
                }
                if !(0.005..3.0).contains(&e[1]) {
                    continue;
                }
                // Ignore stray renderer bounds not near this player's root.
                if (c[0] - ppos[0]).abs() > 2.0
                    || (c[2] - ppos[2]).abs() > 2.5
                    || (c[1] - ppos[1]).abs() > 3.2
                {
                    continue;
                }
                ymin = ymin.min(c[1] - e[1]);
                ymax = ymax.max(c[1] + e[1]);
                count += 1;
            }
            if count > 0 && (0.25..3.2).contains(&(ymax - ymin)) {
                body.push_str(&format!(
                    "bounds {:x} {:.4} {:.4}\n",
                    p as usize, ymin, ymax
                ));
            }
            // Live skeleton points (follow the current animation frame, so they
            // track crouch/prone/slide/jump). Published per player as
            // `bone <hex root> <head|neck|chest|hips> <x> <y> <z>`; cmaim prefers
            // these over the cached-AABB `bounds` span whenever present.
            for &r in rs.iter() {
                if !is_alive(r) {
                    continue;
                }
                // Weapons are skinned too and their bones are named Base_Weapon,
                // Trigger, Barrel, Mag... Filter to the character body layers
                // (Player=14, PlayerRagdoll=15) so we read the humanoid skeleton.
                let layer = self
                    .renderer_layers
                    .get(&(r as usize))
                    .copied()
                    .unwrap_or(15);
                if layer != 14 && layer != 15 {
                    continue;
                }
                let Some(bp) = self.skinned_bone_points(r) else {
                    continue;
                };
                // Reject skinned weapons/props: only a humanoid skeleton has
                // head/neck/spine/hip names.
                if !bp.named {
                    continue;
                }
                for (role, pt) in [
                    ("head", bp.head),
                    ("neck", bp.neck),
                    ("chest", bp.chest),
                    ("hips", bp.hips),
                    ("lowest", bp.lowest),
                ] {
                    if let Some(pt) = pt {
                        body.push_str(&format!(
                            "bone {:x} {} {:.4} {:.4} {:.4}\n",
                            p as usize, role, pt[0], pt[1], pt[2]
                        ));
                    }
                }
                break;
            }
            // Per-player visibility for wallbang targeting: 1 when any body
            // renderer is currently in line of sight from the local camera, 0
            // when the whole body is occluded. This reads the same debounced
            // visibility state that drives the CHAMS colouring (green in sight
            // / red occluded), so the aimbot's view of "occluded" matches what
            // is drawn on screen.
            let any_visible = any_body_part_visible(rs.iter().map(|&r| {
                let key = r as usize;
                let layer = self.renderer_layers.get(&key).copied().unwrap_or(15);
                let vis = self
                    .visibility_state
                    .get(&key)
                    .map(|e| e.0)
                    .unwrap_or(false);
                (layer, vis)
            }));
            body.push_str(&format!(
                "vis {:x} {}\n",
                p as usize,
                if any_visible { 1 } else { 0 }
            ));
        }
        if !body.is_empty() {
            crate::log::log_once(
                "bounds-nonempty",
                &format!(
                    "player bounds published: {} bytes, sample: {}",
                    body.len(),
                    body.lines().next().unwrap_or("")
                ),
            );
        }
        let tmp = "/tmp/cm_player_bounds.tmp";
        let dst = "/tmp/cm_player_bounds.txt";
        // Team ids ride in the SAME file: `/tmp/cm_player_bounds.txt` is read
        // once per frame by cmaim, and a second per-frame file read was one of
        // the causes of the measured aimbot lag (t8 / finding f1).
        // Called from `publish_players_state`, already throttled to the slow
        // bounds cadence (every 10th tick), so no extra condition is needed.
        body.push_str(&self.publish_player_teams());
        if std::fs::write(tmp, body).is_ok() {
            let _ = std::fs::rename(tmp, dst);
        }
    }

    /// Log the real `BoltHitbox` template geometry once per run so the
    /// documented numbers can be re-checked against any game build. These are
    /// static local-space descriptors (relative to the PlayerRoot), two probes
    /// minutes apart were byte-identical, so they are logged, not published.
    unsafe fn probe_hitbox_geometry(&mut self) {
        let Some(p) = self.read_players().into_iter().find(|&p| !p.is_null()) else {
            return;
        };
        let mut parts = Vec::new();
        for (tag, off) in [
            ("body", OFF_PLAYER_BODY_HITBOX),
            ("head", OFF_PLAYER_HEAD_HITBOX),
        ] {
            let hb = *((p as *const u8).add(off) as *const *mut c_void);
            if hb.is_null() {
                continue;
            }
            let center_y = *((hb as *const u8).add(OFF_HITBOX_CENTER + 4) as *const f32);
            let box_y = *((hb as *const u8).add(OFF_HITBOX_BOX_SIZE + 4) as *const f32);
            if !center_y.is_finite() || !box_y.is_finite() {
                continue;
            }
            let (lo, hi) = hitbox_y_span(center_y, box_y);
            parts.push(format!(
                "{tag} center_y={center_y:.3} box_y={box_y:.3} span={lo:.3}..{hi:.3}"
            ));
        }
        if !parts.is_empty() {
            log_line(&format!("hitbox templates: {}", parts.join(" | ")));
            self.hitboxes_logged = true;
        }
    }

    /// Publish the live render camera pose for the external ESP/aimbot helper.
    /// Written atomically to /tmp/cm_camera_state.txt on the main thread.
    unsafe fn publish_camera_state(&self) {
        let local = self.local_player();
        let Some((p, fwd, up, right, fov)) = self.render_camera_pose(local) else {
            return;
        };
        let body = format!(
            "pos {:.4} {:.4} {:.4}\nfwd {:.4} {:.4} {:.4}\nup {:.4} {:.4} {:.4}\nright {:.4} {:.4} {:.4}\nfov {:.4}\n",
            p[0], p[1], p[2], fwd[0], fwd[1], fwd[2], up[0], up[1], up[2], right[0], right[1], right[2], fov
        );
        let tmp = "/tmp/cm_camera_state.tmp";
        let dst = "/tmp/cm_camera_state.txt";
        if std::fs::write(tmp, body).is_ok() {
            let _ = std::fs::rename(tmp, dst);
        }
    }

    /// Actual current world position of the player's PlayerRoot Transform (feet),
    /// read through the IL2CPP API; the network/heard position field can be stale.
    unsafe fn player_transform_position(&self, p: *mut c_void) -> Option<[f32; 3]> {
        if p.is_null() {
            return None;
        }
        let tr = self.invoke0(self.comp_get_transform, p);
        if tr.is_null() {
            return None;
        }
        let pb = self.invoke0(self.transform_get_position, tr);
        if pb.is_null() {
            return None;
        }
        let mut pos = [0f32; 3];
        std::ptr::copy_nonoverlapping((pb as *const u8).add(0x10), pos.as_mut_ptr() as *mut u8, 12);
        if !pos.iter().all(|v| v.is_finite()) {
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

    /// False when the player's PlayerHealth reports 0 (dead/ragdoll).
    unsafe fn player_alive(&self, p: *mut c_void) -> bool {
        if p.is_null() {
            return false;
        }
        let hp = *((p as *const u8).add(OFF_PLAYER_HEALTH) as *const *mut c_void);
        if hp.is_null() || (hp as usize) % 8 != 0 {
            return true;
        }
        let health = *((hp as *const u8).add(OFF_HEALTH_LAST_KNOWN) as *const i32);
        health_alive(true, health)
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

    /// Debounced per-renderer visibility (see `stable_visibility_step`).
    fn stable_visibility(&mut self, renderer_key: usize, raw: bool) -> bool {
        let entry = self
            .visibility_state
            .entry(renderer_key)
            .or_insert((false, 0));
        stable_visibility_step(entry, raw)
    }

    /// Per-renderer visibility: sample up to five points around the renderer
    /// bounds (centre, top, bottom, left, right) and return true if any sample
    /// has a clear Physics.Linecast from the local camera.
    unsafe fn renderer_visible(&self, cam: Option<[f32; 3]>, renderer: *mut c_void) -> bool {
        let Some(cam) = cam else {
            return false;
        };
        let mut samples: Vec<[f32; 3]> = Vec::with_capacity(5);
        let b = self.invoke0(self.bounds_getter, renderer);
        if !b.is_null() {
            let mut c = [0f32; 3];
            let mut e = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (b as *const u8).add(0x10),
                c.as_mut_ptr() as *mut u8,
                12,
            );
            std::ptr::copy_nonoverlapping(
                (b as *const u8).add(0x1c),
                e.as_mut_ptr() as *mut u8,
                12,
            );
            if c.iter().all(|v| v.is_finite()) && e.iter().all(|v| v.is_finite()) {
                samples.extend(bounds_samples(c, e));
            }
        }
        if samples.is_empty() {
            let tr = self.invoke0(self.comp_get_transform, renderer);
            let pb = self.invoke0(self.transform_get_position, tr);
            if pb.is_null() {
                return false;
            }
            let mut p = [0f32; 3];
            std::ptr::copy_nonoverlapping(
                (pb as *const u8).add(0x10),
                p.as_mut_ptr() as *mut u8,
                12,
            );
            if !p.iter().all(|v| v.is_finite()) {
                return false;
            }
            samples.push([p[0], p[1] + 1.0, p[2]]);
        }
        for sample in samples {
            if !self.linecast_blocked(cam, sample) {
                return true;
            }
        }
        false
    }

    unsafe fn tick(&mut self) {
        let players = self.read_players();
        if !self.first_tick_logged {
            self.first_tick_logged = true;
            log_line(&format!(
                "tick: players={} mode=part-visibility",
                players.len()
            ));
        }
        if !self.hitboxes_logged && !players.is_empty() {
            self.probe_hitbox_geometry();
        }
        if players.is_empty() {
            if !self.last_summary.is_empty() {
                log_line("players gone: clearing CHAMS state");
                self.last_summary.clear();
            }
            if self.wireframe_on {
                self.wireframe_disable();
                self.wireframe_on = false;
            }
            self.restore_all_colored();
            self.match_active = false;
            self.applied_renderers.clear();
            self.original_materials.clear();
            self.visibility_state.clear();
            self.actor_renderers.clear();
            self.renderer_layers.clear();
            self.bone_roles.clear();
            self.player_sig.clear();
            self.all_renderers.clear();
            if !self.renderers_array_handle.is_null() {
                (self.api.gchandle_free)(self.renderers_array_handle);
                self.renderers_array_handle = std::ptr::null_mut();
            }
            if !self.old_renderers_array_handle.is_null() {
                (self.api.gchandle_free)(self.old_renderers_array_handle);
                self.old_renderers_array_handle = std::ptr::null_mut();
            }
            self.last_reapply_tick = 0;
            self.last_map_tick = 0;
            return;
        }
        if !self.match_active {
            // First tick of a new match: build fresh materials in the match
            // scene (a material created while sitting in the menu can be
            // invalidated by the scene transition) and apply on the next tick.
            self.match_active = true;
            self.materials_ready = false;
            self.material_enemy = std::ptr::null_mut();
            self.material_visible = std::ptr::null_mut();
            self.applied_renderers.clear();
            self.visibility_state.clear();
            log_line("match start: rebuilding CHAMS materials");
            return;
        }
        // Periodically re-apply in case the game reassigns renderer materials.
        if self.last_reapply_tick == 0 || self.ticks.saturating_sub(self.last_reapply_tick) > 450 {
            self.applied_renderers.clear();
            self.last_reapply_tick = self.ticks;
        }
        let local = self.local_player();
        // Map scene renderers (player/actor layers only) to players by position.
        let sig: Vec<usize> = players.iter().map(|&p| p as usize).collect();
        let under_mapped = players.iter().any(|&p| {
            p != local
                && self.player_alive(p)
                && self.player_position(p).is_some()
                && self
                    .actor_renderers
                    .get(&(p as usize))
                    .is_none_or(|v| v.len() < 5)
        });
        let need_map = sig != self.player_sig
            || self.ticks.saturating_sub(self.last_map_tick) >= 300
            || (under_mapped && self.ticks.saturating_sub(self.last_map_tick) >= 60);
        if need_map {
            self.refresh_scene_renderers();
            self.map_actor_renderers(&players);
            self.player_sig = sig;
            self.last_map_tick = self.ticks;
        }
        // Layer-name probe -> environment-only raycast mask for line of sight.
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
        let mut summary = Vec::new();
        let mut newly_applied = 0usize;
        for (idx, &p) in players.iter().enumerate() {
            if p == local {
                summary.push(format!("{idx}:L"));
                continue;
            }
            if !self.player_alive(p) {
                // Dead player (ragdoll): put back original materials on any
                // parts previously coloured for them so corpses stay clean.
                if let Some(parts) = self.actor_renderers.remove(&(p as usize)) {
                    for r in parts {
                        self.restore_material(r);
                    }
                }
                summary.push(format!("{idx}:D"));
                continue;
            }
            let renderers = self
                .actor_renderers
                .get(&(p as usize))
                .cloned()
                .unwrap_or_default();
            let mut green = 0usize;
            let mut red = 0usize;
            for (ri, r) in renderers.iter().enumerate() {
                if !is_alive(*r) {
                    continue;
                }
                let key = *r as usize;
                let known = self.applied_renderers.contains_key(&key);
                // First sighting is evaluated immediately; afterwards each
                // renderer is refreshed every 10 ticks (spread across ticks).
                if !known || (self.ticks as usize + ri) % 10 == 0 {
                    let raw = self.renderer_visible(cam, *r);
                    let visible = self.stable_visibility(key, raw);
                    let desired =
                        pick_material(visible, self.material_enemy, self.material_visible);
                    if self.applied_renderers.get(&key).copied() != Some(desired) {
                        self.apply_material(*r, desired);
                        self.applied_renderers.insert(key, desired);
                        newly_applied += 1;
                    }
                }
                if self.applied_renderers.get(&key).copied() == Some(self.material_visible) {
                    green += 1;
                } else {
                    red += 1;
                }
            }
            summary.push(format!("{idx}:G{green}/R{red} n={}", renderers.len()));
        }
        let line = summary.join(" | ");
        let changed = line != self.last_summary;
        let heartbeat = self.ticks.saturating_sub(self.last_log_tick) >= 1800;
        if self.last_summary.is_empty()
            || (changed && self.ticks.saturating_sub(self.last_log_tick) >= 120)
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

/// Used by the hook installer to fetch the GetRandomSpreadDirection `MethodInfo*`.
pub fn silent_aim_method_ptr() -> *mut c_void {
    if let Ok(g) = CHAMS.lock() {
        if let Some(c) = g.as_ref() {
            return c.silent_aim_method();
        }
    }
    std::ptr::null_mut()
}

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
    fn bone_role_map_keeps_the_first_match_per_role() {
        let mut m = BoneRoleMap::default();
        for (i, name) in [
            "Root", "Hips", "Spine", "Spine1", "Neck", "Head", "Head_end",
        ]
        .iter()
        .enumerate()
        {
            m.record(i, name);
        }
        // First Hips/Spine/Neck/Head win; later duplicates ("Spine1",
        // "Head_end") must not overwrite them.
        assert_eq!(m.hips, Some(1));
        assert_eq!(m.chest, Some(2));
        assert_eq!(m.neck, Some(4));
        assert_eq!(m.head, Some(5));
        assert_eq!(m.named, 4);
        assert!(m.is_humanoid());
    }

    #[test]
    fn bone_role_map_rejects_a_skinned_weapon_skeleton() {
        // A gun is skinned too, but none of its bones are humanoid role names,
        // so the map must stay non-humanoid and the bone walk gets skipped.
        let mut m = BoneRoleMap::default();
        for (i, name) in ["Base_Weapon", "Trigger", "Barrel", "Mag"]
            .iter()
            .enumerate()
        {
            m.record(i, name);
        }
        assert_eq!(m.named, 0);
        assert!(!m.is_humanoid());
        assert_eq!((m.head, m.neck, m.chest, m.hips), (None, None, None, None));
    }

    #[test]
    fn team_lines_anchors_ids_on_the_local_player() {
        // Scoreboard put local (cached 0xAA) and mate 0xBB in list A, enemy
        // 0xCC in list B. Published ids must be relative to us: 1 = our team.
        let mut team_of: HashMap<usize, u8> = HashMap::new();
        team_of.insert(0xAA, TEAM_A);
        team_of.insert(0xBB, TEAM_A);
        team_of.insert(0xCC, TEAM_B);
        let players = [(0x10, 0xAA), (0x20, 0xBB), (0x30, 0xCC)];
        let out = Chams::team_lines(&team_of, 0xAA, &players);
        assert_eq!(out, "team 10 1\nteam 20 1\nteam 30 2\n");
    }

    #[test]
    fn team_lines_relabels_when_the_local_player_is_on_list_b() {
        // Same lists, but the local player is in list B: ids must still read
        // 1 = ours, so list B members become 1 and list A members become 2.
        let mut team_of: HashMap<usize, u8> = HashMap::new();
        team_of.insert(0xAA, TEAM_B);
        team_of.insert(0xBB, TEAM_A);
        let players = [(0x10, 0xAA), (0x20, 0xBB)];
        let out = Chams::team_lines(&team_of, 0xAA, &players);
        assert_eq!(out, "team 10 1\nteam 20 2\n");
    }

    #[test]
    fn team_lines_publishes_nothing_without_an_anchored_local_team() {
        // Unknown local team (missing from the board, or FFA/empty map) must
        // publish nothing, so the aimbot filters nobody instead of everybody.
        let mut team_of: HashMap<usize, u8> = HashMap::new();
        team_of.insert(0xBB, TEAM_A);
        let players = [(0x10, 0xAA), (0x20, 0xBB)];
        assert_eq!(Chams::team_lines(&team_of, 0xAA, &players), "");
        assert_eq!(Chams::team_lines(&HashMap::new(), 0xAA, &players), "");
        // A player whose cached data is unknown is simply omitted.
        let mut t2: HashMap<usize, u8> = HashMap::new();
        t2.insert(0xAA, TEAM_A);
        assert_eq!(
            Chams::team_lines(&t2, 0xAA, &[(0x10, 0xAA), (0x20, 0)]),
            "team 10 1\n"
        );
    }

    #[test]
    fn bone_role_map_matches_names_case_insensitively() {
        let mut m = BoneRoleMap::default();
        m.record(3, "PELVIS");
        m.record(7, "HEAD");
        assert_eq!(m.hips, Some(3));
        assert_eq!(m.head, Some(7));
        assert!(m.is_humanoid());
    }

    #[test]
    fn actor_layer_filter_excludes_world_and_local_fx() {
        // 15 PlayerRagdoll carries live character-body meshes too; dead
        // players are excluded by health instead of by layer.
        for layer in [14, 15, 17, 18, 19] {
            assert!(is_actor_layer(layer), "layer {layer} should be actor");
        }
        // World geometry (0), local hands (9), dropped weapons (10), UI (5),
        // platforms/triggers (23, 31).
        for layer in [0, 1, 5, 9, 10, 11, 13, 16, 23, 31] {
            assert!(!is_actor_layer(layer), "layer {layer} should be excluded");
        }
    }

    #[test]
    fn health_filter_marks_zero_dead_and_keeps_unknown_alive() {
        assert!(!health_alive(true, 0));
        assert!(!health_alive(true, -5));
        assert!(health_alive(true, 30));
        assert!(health_alive(true, 100));
        // Missing health component or corrupt/implausible value -> unknown.
        assert!(health_alive(false, 0));
        assert!(health_alive(true, 999_999));
        assert!(health_alive(true, i32::MIN));
    }

    #[test]
    fn bounds_samples_cover_centre_and_edges() {
        let samples = bounds_samples([1.0, 2.0, 3.0], [2.0, 4.0, 6.0]);
        assert_eq!(samples[0], [1.0, 2.0, 3.0]);
        assert_eq!(samples[1], [1.0, 4.0, 3.0]);
        assert_eq!(samples[2], [1.0, 0.0, 3.0]);
        assert!((samples[3][0] - 2.2).abs() < 1e-6);
        assert!((samples[4][0] + 0.2).abs() < 1e-6);
        assert!(samples.iter().all(|p| p[1] == 2.0 || p[0] == 1.0));
    }

    #[test]
    fn debounce_requires_two_agreeing_samples_in_both_directions() {
        let mut state = (false, 0);
        assert!(!stable_visibility_step(&mut state, false));
        // First clear sample: still occluded (red), second: in sight (green).
        assert!(!stable_visibility_step(&mut state, true));
        assert!(stable_visibility_step(&mut state, true));
        // One blocked sample does not flip back yet (reduces flicker).
        assert!(stable_visibility_step(&mut state, false));
        // Two consecutive blocked samples flip to occluded (red).
        assert!(!stable_visibility_step(&mut state, false));
        assert!(!stable_visibility_step(&mut state, true));
        assert!(stable_visibility_step(&mut state, true));
    }

    #[test]
    fn visibility_picks_in_sight_material_only_when_visible() {
        let red = 0x1000usize as *mut c_void;
        let green = 0x2000usize as *mut c_void;
        assert_eq!(pick_material(true, red, green), green);
        assert_eq!(pick_material(false, red, green), red);
    }

    #[test]
    fn wireframe_uses_unity_mesh_topology_lines_and_restores_triangles() {
        // UnityEngine.MeshTopology: Triangles = 0, Quads = 2, Lines = 3,
        // LineStrip = 4, Points = 5. Passing 2 (Quads) was the wireframe bug.
        assert_eq!(MESH_TOPOLOGY_LINES, 3);
        assert_eq!(MESH_TOPOLOGY_TRIANGLES, 0);
        assert_ne!(MESH_TOPOLOGY_LINES, 2);
    }

    #[test]
    fn triangles_expand_into_three_line_edges_per_triangle() {
        assert_eq!(
            triangles_to_line_indices(&[0, 1, 2]),
            vec![0, 1, 1, 2, 2, 0]
        );
        assert_eq!(
            triangles_to_line_indices(&[0, 1, 2, 2, 3, 0]),
            vec![0, 1, 1, 2, 2, 0, 2, 3, 3, 0, 0, 2]
        );
        // Empty input stays empty; trailing partial triangle is ignored.
        assert!(triangles_to_line_indices(&[]).is_empty());
        assert_eq!(triangles_to_line_indices(&[7, 8]), Vec::<i32>::new());
    }

    #[test]
    fn hitbox_spans_match_the_builds_live_templates() {
        // Values read live from BoltHitbox._center.y / _boxSize.y on PID 455735
        // (same for every player, see docs/FINDINGS.md).
        assert_eq!(hitbox_y_span(1.38, 1.50), (0.63, 2.13));
        assert_eq!(hitbox_y_span(0.69, 1.38), (0.0, 1.38));
        // The ESP/aim constants fall inside those spans.
        assert!((0.63..=2.13).contains(&1.54));
        assert!((0.63..=2.13).contains(&1.50));
        assert!((0.0..=1.38).contains(&1.00));
    }

    #[test]
    fn per_player_visibility_is_any_sight_of_a_body_part() {
        // One visible body part is enough for the player to count as in sight.
        assert!(any_body_part_visible([(14, false), (15, true)].into_iter()));
        assert!(any_body_part_visible([(14, true)].into_iter()));
        // Every body part occluded => the player is occluded.
        assert!(!any_body_part_visible(
            [(14, false), (15, false)].into_iter()
        ));
        // Nothing known about the player => not "visible" (occluded).
        assert!(!any_body_part_visible(std::iter::empty()));
        // Weapon (17), obstacle (18) and prop (19) parts never make a player
        // visible: they are not the character's body.
        assert!(!any_body_part_visible(
            [(17, true), (18, true), (19, true)].into_iter()
        ));
        // ...and they do not mask a genuinely occluded body either.
        assert!(!any_body_part_visible(
            [(14, false), (17, true)].into_iter()
        ));
    }

    #[test]
    fn body_layer_is_only_player_and_ragdoll() {
        for layer in [14, 15] {
            assert!(is_body_layer(layer), "layer {layer} is a body layer");
        }
        for layer in [0, 5, 9, 10, 16, 17, 18, 19, 23, 31] {
            assert!(!is_body_layer(layer), "layer {layer} is not a body layer");
        }
    }
}
