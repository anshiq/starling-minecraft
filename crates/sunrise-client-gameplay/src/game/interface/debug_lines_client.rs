use crate::game::ClientGame;
use mod_api::EntityId;
use sunrise_client::{
    debug_entries::{self, ENTRIES},
    debug_layout::{Displayer, Fact, Group},
    debug_overlay as overlay, debug_widgets,
};
use sunrise_core::java_number;
use sunrise_gameplay_common::game::debug_lines::{
    LOAD_MAP_RADIUS, LOOKING_AT_RANGE, SERVER_ENTRIES, ServerDebug, debug_entity_count,
    debug_entity_sections,
};
use sunrise_gameplay_common::game::dragon_common::SPECIAL;
use sunrise_world::heightmap::HeightmapType;

/// The heightmaps the server thread reports, in `ServerDebug::heights`' order.
const SERVER_HEIGHTMAPS: [HeightmapType; 4] = [
    HeightmapType::WorldSurface,
    HeightmapType::OceanFloor,
    HeightmapType::MotionBlocking,
    HeightmapType::MotionBlockingNoLeaves,
];

/// The server thread's last report, kept until it publishes another.
#[derive(Default)]
pub(in crate::game) struct DebugLinesCache {
    revision: Option<u64>,
    lines: ServerDebug,
}

impl ClientGame<'_> {
    pub(in crate::game::client_side) fn reset_server_debug_lines(&mut self) {
        *self.client.debug_server_lines.get_mut() = Default::default();
    }

    /// `Minecraft.crosshairPickEntity`'s type and position: the nearest entity under the
    /// crosshair before any block.
    pub(in crate::game::client_side) fn debug_crosshair_entity(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(String, [f64; 3])> {
        type Hit = (f64, String, [f64; 3]);
        let mut best: Option<Hit> = None;
        let mut offer = |lp: &mut crate::game::ClientTurn, hit: Option<Hit>| {
            if let Some(hit) = hit
                && self.before_block(lp, hit.0)
                && best.as_ref().is_none_or(|b| hit.0 < b.0)
            {
                best = Some(hit);
            }
        };
        // `Entity.position()` of the entity stored under `key`.
        let at = |key| {
            let p = self.client.replica_store.base(key)?.position();
            Some([p.x, p.y, p.z])
        };
        let hit = self.mob_hit(lp).and_then(|(k, d, _)| {
            let kind = lp.common.lv.bodies.mobs.get(k)?.kind.id.to_string();
            Some((d, kind, at(k)?))
        });
        offer(lp, hit);
        let hit = self.boat_hit(lp).and_then(|(k, d)| {
            let kind = lp.common.lv.bodies.boats.get(k)?.entity_type();
            Some((d, kind, at(k)?))
        });
        offer(lp, hit);
        let hit = self.cart_hit(lp).and_then(|(k, d)| {
            let kind = lp.common.lv.bodies.carts.get(k)?.kind.id().to_owned();
            Some((d, kind, at(k)?))
        });
        offer(lp, hit);
        let hit = self
            .armor_stand_hit(lp)
            .and_then(|(k, d, _)| Some((d, "minecraft:armor_stand".to_owned(), at(k)?)));
        offer(lp, hit);
        let hit = self.frame_hit(lp).and_then(|(k, d)| {
            let kind = lp.common.lv.bodies.item_frames.get(k)?.kind().to_owned();
            Some((d, kind, at(k)?))
        });
        offer(lp, hit);
        let hit = self
            .painting_hit(lp)
            .and_then(|(k, d)| Some((d, "minecraft:painting".to_owned(), at(k)?)));
        offer(lp, hit);
        // The dragon's parts and the end crystals share one picker: the parts numbered from
        // `SPECIAL`, a crystal by its wire id.
        let hit = self.dragon_hit(lp).and_then(|(id, d)| {
            let (kind, p) = match id.checked_sub(SPECIAL) {
                Some(part) => {
                    let (_, dragon) = lp.common.lv.bodies.dragons.iter().next()?;
                    let part = usize::try_from(part).ok().filter(|&i| i < 8)?;
                    ("minecraft:ender_dragon", dragon.part_geometry(part).0)
                }
                None => {
                    let (_, crystal) = lp.common.lv.bodies.crystals.iter().find(|(key, _)| {
                        self.client.replicas.wire_of_key(*key).map(EntityId::get) == Some(id)
                    })?;
                    ("minecraft:end_crystal", crystal.position)
                }
            };
            Some((d, kind.to_owned(), [p.x, p.y, p.z]))
        });
        offer(lp, hit);
        best.map(|b| (b.1, b.2))
    }
    /// `DebugEntryBiome`: the client level's biome at the feet, inside the
    /// build height.
    pub(in crate::game::client_side) fn debug_biome_line(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
    ) {
        let Some([x, y, z]) = self.debug_feet(lp) else {
            return;
        };
        if y < lp.common.lv.world.bottom_y() || y >= lp.common.lv.world.top_y() {
            return;
        }
        if let Some(biome) = lp.common.lv.world.biome_name_at_loaded_or(
            self.client.streaming.biome_zoom,
            sunrise_gameplay_common::world_biomes!(self.common),
            x,
            y,
            z,
            true,
        ) {
            d.fact(Group::Position, "Biome", Fact::default().value(biome));
        }
    }
    /// `Entity.pick(20, 0, false)` from the camera: the block outline hit.
    pub(in crate::game::client_side) fn debug_block_hit(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[i32; 3]> {
        let (origin, dir) = self.aim(lp)?;
        Some(self.clip_ray(lp, origin, dir, LOOKING_AT_RANGE)?.pos)
    }
    /// `LevelExtractor.sectionStatistics`: the sections drawn of the view
    /// area's (smart culling is always on), the render distance, and the
    /// meshes queued (Sunrise has no buffer pool, so no buffer is ever free).
    pub(in crate::game::client_side) fn debug_chunk_render_line(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
    ) {
        let Some(r) = self.client.renderer.0.as_ref() else {
            return;
        };
        let distance = self.client.settings.render_distance;
        let side = (distance * 2 + 1) as usize;
        let total = side * side * (lp.common.lv.world.layout().height() / 16) as usize;
        let mut fact = |name: &str, value: Fact| d.fact(Group::ChunkRendering, name, value);
        fact(
            "Chunk Sections",
            Fact::default()
                .value(r.drawn_sections)
                .text(" / ")
                .value(total),
        );
        fact("View Distance", Fact::default().value(distance));
        fact(
            "Queued",
            Fact::default().value(self.client.streaming.pending()),
        );
        fact("Avail Buffers", Fact::default().value(0));
    }
    /// `DebugEntryChunkSourceStats`: the client's chunk storage and entities
    /// (with the sections holding them and the chunks that tick them), and
    /// the server level's when this game runs it.
    pub(in crate::game::client_side) fn debug_chunk_source_lines(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
        server: Option<&ServerDebug>,
    ) {
        if lp.common.pl.player.is_none() {
            return;
        }
        let range = self
            .client
            .remote
            .as_ref()
            .map_or(self.client.settings.render_distance, |r| r.view_distance);
        let side = (2 * (range.max(2) + 3) + 1) as usize;
        let loaded = lp.common.lv.world.chunks.len();
        let chunks = Fact::default()
            .value(loaded)
            .text(" loaded (")
            .value(side * side)
            .text(" max)");
        d.fact(Group::PerformanceImpactors, "Client Chunks", chunks);
        let entities = Fact::default()
            .value(debug_entity_count(self.client.replica_store.view()))
            .text(" in ")
            .value(debug_entity_sections(self.client.replica_store.view()))
            .text(" sections (")
            .value(loaded)
            .text(" ticking chunks)");
        d.fact(Group::PerformanceImpactors, "Client Entities", entities);
        // ServerLevel.gatherChunkSourceStats: the chunk map's size, then
        // PersistentEntitySectionManager's known and visible entities, its
        // sections, the chunks it loaded and sees, and its two queues
        // (Sunrise loads a chunk's entities with it: both stay empty).
        if let Some((loaded, entities, sections)) = server.and_then(|s| s.chunks) {
            d.fact(
                Group::PerformanceImpactors,
                "Server Chunks",
                Fact::default().value(loaded).value(" loaded"),
            );
            let stats = format!("{entities},{entities},{sections},{loaded},{loaded},0,0");
            d.fact(
                Group::PerformanceImpactors,
                "Server Entities",
                Fact::default().value(stats),
            );
        }
    }
    /// `DebugEntryEntityRenderStats`: the mobs drawn last frame of the
    /// level's entities, and the server's simulation distance.
    pub(in crate::game::client_side) fn debug_entity_render_line(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
    ) {
        if lp.common.pl.player.is_none() {
            return;
        }
        let simulation = self
            .client
            .remote
            .as_ref()
            .map_or(self.client.settings.simulation_distance, |r| {
                r.simulation_distance
            });
        let entities = Fact::default()
            .value(self.client.rendered_mobs.get())
            .text(" / ")
            .value(debug_entity_count(self.client.replica_store.view()));
        d.fact(Group::Misc, "Entities", entities);
        d.fact(
            Group::Misc,
            "Simulation Distance",
            Fact::default().value(simulation),
        );
    }
    /// Every enabled entry's lines, by identifier.
    pub fn debug_entry_lines(
        &self,
        lp: &mut crate::game::ClientTurn,
        d: &mut Displayer,
        framebuffer: [i32; 2],
    ) {
        let reduced = self.reduced_debug_info();
        let mut paths: Vec<&str> = ENTRIES
            .iter()
            .map(|e| e.path)
            .filter(|path| {
                self.client.debug_entries.0.enabled(
                    &self.client.registered_debug_entries.0,
                    path,
                    self.client.debug,
                    reduced,
                )
            })
            .collect();
        paths.sort_unstable();
        let server = self.server_debug(
            lp,
            paths.iter().any(|p| SERVER_ENTRIES.contains(p)),
            paths.contains(&"chunk_load_status"),
        );
        for path in paths {
            match path {
                "biome" => self.debug_biome_line(lp, d),
                "chunk_render_stats" => self.debug_chunk_render_line(lp, d),
                "chunk_source_stats" => self.debug_chunk_source_lines(lp, d, server.as_ref()),
                "chunk_load_status" => {
                    if let Some(server) = &server
                        && !server.load_map.is_empty()
                    {
                        let map = debug_widgets::load_map(LOAD_MAP_RADIUS, &server.load_map);
                        d.widget(Group::ChunkGeneration, map);
                    }
                }
                "chunk_section_status" => self.debug_section_map(lp, d),
                "lightmap_texture" => {
                    // The texture drawn now, once it has been read back (`lightmap_sample`).
                    if let Some(pixels) = self
                        .client
                        .renderer
                        .0
                        .as_ref()
                        .and_then(|r| r.lightmap_sample())
                    {
                        d.widget(Group::Light, debug_widgets::lightmap(pixels));
                    }
                }
                "day_count" => {
                    if lp.common.pl.player.is_some() {
                        let day = self.common.day_time(&lp.common.lv).div_euclid(24000);
                        d.fact(Group::Misc, "Day", Fact::default().value(day));
                    }
                }
                "entity_render_stats" => self.debug_entity_render_line(lp, d),
                "entity_spawn_counts" => {
                    if let Some((chunks, counts)) = server.as_ref().and_then(|s| s.spawn_counts) {
                        overlay::spawn_counts(d, chunks, &counts);
                    }
                }
                "fps" => self.debug_fps_line(lp, d),
                "game_version" => d.priority(format!(
                    "Minecraft {v} ({v}/sunrise)",
                    v = sunrise_sim::save::VERSION_NAME
                )),
                "gpu_utilization" => overlay::gpu_utilization(d, self.client.gpu_utilization),
                "heightmap" => self.debug_heightmap_lines(lp, d, server.as_ref()),
                "light_levels" => {
                    if let Some(feet) = self.debug_feet(lp) {
                        let light = lp.common.lv.world.light(feet[0], feet[1], feet[2]);
                        overlay::light(d, light >> 4, light & 15);
                    }
                }
                "local_difficulty" => {
                    if let Some(difficulty) = server.as_ref().and_then(|s| s.difficulty) {
                        overlay::local_difficulty(d, difficulty);
                    }
                }
                "looking_at_block_state" | "looking_at_block_tags" => {
                    self.debug_looking_at_block(lp, d, path == "looking_at_block_state");
                }
                "looking_at_entity" | "looking_at_entity_tags" => {
                    if let Some((kind, at)) = self.debug_crosshair_entity(lp) {
                        if path == "looking_at_entity" {
                            let [x, y, z] = at.map(|v| java_number::format_fixed(v, 2));
                            let at = Fact::default()
                                .value(x)
                                .text(", ")
                                .value(y)
                                .text(", ")
                                .value(z);
                            d.fact(Group::LookingAtEntity, "Coordinates", at);
                            d.fact(Group::LookingAtEntity, "Type", Fact::default().value(&kind));
                        } else {
                            d.lines(
                                Group::LookingAtEntity,
                                overlay::tag_lines(
                                    self.items().entity_type_tags.members().iter(),
                                    &kind,
                                ),
                            );
                        }
                    }
                }
                "looking_at_fluid_state" | "looking_at_fluid_tags" => {
                    self.debug_looking_at_fluid(lp, d, path == "looking_at_fluid_state");
                }
                "memory" => self.client.memory_meter.borrow_mut().report(d),
                "particle_render_stats" => d.fact(
                    Group::PerformanceImpactors,
                    "Particles",
                    Fact::default().value(self.client.particles.0.len()),
                ),
                "player_position" => {
                    if let Some(cam) = self.camera_subject(lp) {
                        overlay::position(
                            d,
                            cam.camera.position,
                            cam.camera.y_rot,
                            cam.camera.x_rot,
                            lp.common.lv.dim().id(),
                            self.client.streaming.forced.len(),
                        );
                    }
                }
                "player_section_position" => {
                    if let Some(feet) = self.debug_feet(lp) {
                        overlay::section_position(d, feet);
                    }
                }
                "player_speed" => {
                    if lp.common.pl.player.is_some() {
                        let speed = self.known_player_movement(lp).length();
                        let fact = Fact::default()
                            .value(java_number::format_fixed(speed, 3))
                            .text(" blocks/tick");
                        d.fact(Group::Position, "Speed", fact);
                    }
                }
                "post_effects" => {
                    let effects = self.requested_post_effects(lp);
                    if !effects.is_empty() {
                        let fact = Fact::default().value(effects.join(", "));
                        d.fact(Group::Misc, "Post Effects", fact);
                    }
                }
                "simple_performance_impactors" => self.debug_performance_lines(d),
                "sound_cache" => {
                    let (buffers, bytes) = self.client.audio.0.cache_stats();
                    overlay::sound_cache(d, buffers, bytes);
                }
                "sound_mood" => {
                    if lp.common.pl.player.is_some() {
                        overlay::sounds(
                            d,
                            self.client.audio.0.engine.used_channels(),
                            [
                                sunrise_client::sound_engine::STATIC_CHANNELS,
                                sunrise_client::sound_engine::STREAMING_CHANNELS,
                            ],
                            self.client.ambience.moodiness,
                        );
                    }
                }
                "system_specs" => {
                    self.debug_system_lines(d, framebuffer);
                    // Sunrise's own: the shader pack's GPU time per pass.
                    let pass_lines = self.client.renderer.0.as_ref().map_or_else(Vec::new, |r| {
                        overlay::shader_pass_lines(&r.shader_pass_times())
                    });
                    if self.client.debug {
                        d.lines(Group::ShaderPasses, pass_lines);
                    }
                    // Sunrise's own passes, in a group of their own.
                    let own_lines = self.client.renderer.0.as_ref().map_or_else(Vec::new, |r| {
                        overlay::labelled_pass_lines("Sunrise GPU", &r.own_pass_times())
                    });
                    if self.client.debug {
                        d.lines(Group::SunrisePasses, own_lines);
                    }
                    let detail_lines = self.client.renderer.0.as_ref().map_or_else(Vec::new, |r| {
                        let support = r.pass_detail_support().filter(|_| r.pass_detail());
                        support.map_or_else(Vec::new, |support| {
                            overlay::pass_detail_lines(
                                &r.own_pass_parts(),
                                &r.own_pass_counters(),
                                support,
                            )
                        })
                    });
                    if self.client.debug {
                        d.lines(Group::PassDetail, detail_lines);
                    }
                }
                "tps" => self.debug_tps_line(lp, d),
                // DebugEntryChunkGeneration, where the world is generated
                // here: the window's server thread publishes its generators.
                "chunk_generation_stats" => {
                    if let Some(feet) = self.debug_feet(lp) {
                        let terrain = self
                            .client
                            .integrated
                            .as_ref()
                            .and_then(|server| server.terrain(lp.common.lv.dim().id()));
                        let dim = lp.common.lv.dim().id();
                        let mut cache = self.client.debug_density.borrow_mut();
                        // `update`: the generator's debug functions.
                        let facts = cache.facts(
                            dim,
                            feet,
                            terrain.map(|t| move || t.density_debug_facts(feet)),
                        );
                        for (name, value) in facts.into_iter().flatten() {
                            d.fact(
                                Group::ChunkGeneration,
                                name.as_str(),
                                Fact::default().value(value),
                            );
                        }
                    }
                }
                // detailed_memory: the JVM's memory pools, which Sunrise
                // has none of. The rest are renderers (debug_renderers.rs).
                _ => {}
            }
        }
        // A native mod's entries come after vanilla's, in registration order.
        for (group, lines) in debug_entries::mod_lines(
            &self.client.registered_debug_entries.0,
            &crate::game::client_side::ClientAtRef { g: self, lp: &*lp },
            &self.client.debug_entries.0,
            self.client.debug,
            reduced,
        ) {
            d.lines(group, lines);
        }
    }
    /// The camera's feet (`Entity.blockPosition`).
    pub(in crate::game::client_side) fn debug_feet(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[i32; 3]> {
        let pos = self.camera_entity_position(lp)?;
        Some(pos.map(|v| v.floor() as i32))
    }
    /// `Entity.pick(20, 0, true)` (`ClipContext.Fluid.ANY`): the first fluid
    /// along the view, under its surface, before the block outline hit.
    pub(in crate::game::client_side) fn debug_fluid_hit(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[i32; 3]> {
        let (origin, dir) = self.aim(lp)?;
        let block = self.clip_ray(lp, origin, dir, LOOKING_AT_RANGE);
        let reach = block.map_or(LOOKING_AT_RANGE, |h| {
            (0..3)
                .map(|i| (h.point[i] - origin[i]).powi(2))
                .sum::<f64>()
                .sqrt()
        });
        let mut t = 0.0;
        while t <= reach {
            let p: [f64; 3] = std::array::from_fn(|i| origin[i] + dir[i] * t);
            let b = p.map(|v| v.floor() as i32);
            if let Some((height, _)) = self
                .common
                .fluid_height_of(&lp.common, b[0], b[1], b[2], None)
                && p[1] - f64::from(b[1]) <= f64::from(height)
            {
                return Some(b);
            }
            t += 0.05;
        }
        block.map(|h| h.pos)
    }
    /// `DebugEntryHeightmap`: the client chunk's heightmaps at the feet,
    /// and the server chunk's.
    pub(in crate::game::client_side) fn debug_heightmap_lines(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
        server: Option<&ServerDebug>,
    ) {
        let Some([x, _, z]) = self.debug_feet(lp) else {
            return;
        };
        if !lp.common.lv.world.loaded(x, z) {
            return;
        }
        // The server computes four types; a `_WG` map holds what its final map does.
        let server_height = |heights: [i32; 4], kind: HeightmapType| {
            let kind = match kind {
                HeightmapType::WorldSurfaceWg => HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg => HeightmapType::OceanFloor,
                other => other,
            };
            let i = SERVER_HEIGHTMAPS
                .iter()
                .position(|k| *k == kind)
                .unwrap_or(0);
            heights[i] - 1
        };
        let heights = server.and_then(|s| s.heights);
        let server_height = heights.map(|h| move |kind| server_height(h, kind));
        overlay::heightmaps(
            d,
            |kind| self.common.column_height(&lp.common, kind, x, z) - 1,
            server_height.as_ref().map(|f| f as &dyn Fn(_) -> i32),
        );
    }
    /// `DebugEntryLookingAt.BlockStateInfo` or `BlockTagInfo`.
    pub(in crate::game::client_side) fn debug_looking_at_block(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
        state: bool,
    ) {
        let Some(pos) = self.debug_block_hit(lp) else {
            return;
        };
        let id = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let Some(s) = self.common.pack.assets.registry.state(id) else {
            return;
        };
        if state {
            overlay::state(
                d,
                Group::LookingAtBlock,
                pos,
                &s.name,
                s.properties.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            );
        } else {
            let tags = overlay::tag_lines(&self.items().block_tags, &s.name);
            d.lines(Group::LookingAtBlock, tags);
        }
    }
    /// `DebugEntryLookingAt.FluidStateInfo` or `FluidTagInfo`.
    pub(in crate::game::client_side) fn debug_looking_at_fluid(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
        state: bool,
    ) {
        let Some(pos) = self.debug_fluid_hit(lp) else {
            return;
        };
        let (name, properties) = self.fluid_state(lp, pos);
        if state {
            overlay::state(
                d,
                Group::LookingAtFluid,
                pos,
                &name,
                properties.iter().map(|(k, v)| (*k, v.as_str())),
            );
        } else {
            let tags = overlay::tag_lines(&self.items().fluid_tags, &name);
            d.lines(Group::LookingAtFluid, tags);
        }
    }
    /// `FluidState`'s registered name and properties at `pos`: a source is
    /// `water`/`lava` with `falling`, a flowing one `flowing_*` with `level`.
    pub(in crate::game) fn fluid_state(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
    ) -> (String, Vec<(&'static str, String)>) {
        use sunrise_items::blocks::Fluid;
        let f = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]));
        let kind = match f.fluid {
            Fluid::None => return ("minecraft:empty".into(), Vec::new()),
            Fluid::Water => "water",
            Fluid::Lava => "lava",
            Fluid::Modded => {
                let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                let name = self.common.res.behaviours().fluid(state).kind().name();
                return (
                    name.to_owned(),
                    vec![("falling", f.fluid_falling.to_string())],
                );
            }
        };
        let falling = ("falling", f.fluid_falling.to_string());
        if f.fluid_level == 8 && !f.fluid_falling {
            (format!("minecraft:{kind}"), vec![falling])
        } else {
            (
                format!("minecraft:flowing_{kind}"),
                vec![falling, ("level", f.fluid_level.to_string())],
            )
        }
    }
    /// The integrated server's lines when an entry wants them; the request
    /// (the dimension and the feet, and whether the chunk load map) goes with it, for the next
    /// server tick.
    pub(in crate::game::client_side) fn server_debug(
        &self,
        lp: &crate::game::ClientTurn,
        wanted: bool,
        load_map: bool,
    ) -> Option<ServerDebug> {
        let server = self.client.integrated.as_ref()?;
        let at = self
            .debug_feet(lp)
            .filter(|_| wanted)
            .map(|feet| (lp.common.lv.dim(), feet));
        server.request_debug(at, load_map);
        at?;
        let (revision, sample) = server.debug();
        let mut cache = self.client.debug_server_lines.borrow_mut();
        if cache.revision != Some(revision) {
            cache.lines = sample;
            cache.revision = Some(revision);
        }
        Some(cache.lines.clone())
    }
    /// `DebugEntryChunkSectionStatus`, around the camera the world was last drawn from.
    pub(in crate::game::client_side) fn debug_section_map(
        &self,
        lp: &crate::game::ClientTurn,
        d: &mut Displayer,
    ) {
        let Some(sections) = self
            .client
            .renderer
            .0
            .as_ref()
            .and_then(|r| r.section_columns())
        else {
            return;
        };
        let world = &lp.common.lv.world;
        let streaming = &self.client.streaming;
        let mut compiling: sunrise_core::fast_hash::FxHashSet<(i32, i32)> =
            world // LOOKUP
                .dirty_sections
                .columns()
                .map(|(column, _)| column)
                .collect();
        compiling.extend(streaming.meshing_columns());
        let (cx, cz) = sections.center;
        let map = debug_widgets::section_map(sections.radius, |dx, dz| {
            let key = (cx + dx, cz + dz);
            let in_view = sections.meshed.get(&key).copied();
            debug_widgets::SectionColumn {
                meshed: in_view.is_some(),
                compiling: compiling.contains(&key),
                loaded: world.chunks.contains_key(&key),
                lit: streaming.is_lit(key.0, key.1),
                in_view: in_view == Some(true),
            }
        });
        d.widget(Group::ChunkRendering, map);
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
