use crate::game::ServerGame;
use std::sync::Arc;
use sunrise_command::Registries;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::chat_common::SessionDispatcher;
use sunrise_gameplay_common::game::chat_common::command_export;

impl ServerGame<'_> {
    pub(in crate::game) fn server_sound_event_names(&self) -> Vec<String> {
        // Server sound events come from command-registries.json, not client audio.
        for dir in [&self.common.options.resources, &self.common.ui.vanilla_root] {
            if let Some(export) = command_export(dir, self.common.options.dedicated.is_none()) {
                return export.sounds.clone();
            }
        }
        Vec::new()
    }
    pub(in crate::game) fn server_sync_pack_tag_ids(&mut self) {
        self.sync_pack_tag_ids();
        // Mob effect tags join the export's vanilla ones: 26.4's
        // `/effect give|clear` take a `ResourceOrTagArgument`, whose parse
        // checks the tag against this registry.
        let mut effect_tags = self
            .common
            .ui
            .registries
            .tags("minecraft:mob_effect")
            .to_vec();
        for id in self.server.fns.0.store.files.keys() {
            if let Some(rest) = id.strip_prefix("tags/")
                && let Some((ns, path)) = rest.split_once(':')
                && let Some(path) = path.strip_prefix("mob_effect/")
            {
                effect_tags.push(format!("{ns}:{path}"));
            }
        }
        effect_tags.sort();
        effect_tags.dedup();
        if let Some(entry) = self
            .common
            .ui
            .registries
            .by_registry
            .get_mut("minecraft:mob_effect")
        {
            entry.tags = effect_tags;
        }
    }
    /// The packs' recipes, `recipe/<ns>:<path>` in the store (the built-in pack aside).
    pub(in crate::game) fn server_pack_recipe_ids(&self) -> Vec<String> {
        self.server
            .fns
            .0
            .store
            .files
            .keys()
            .filter_map(|id| id.strip_prefix("recipe/").map(str::to_owned))
            .collect()
    }
    /// Commands the game issues itself (the server console, harnesses, the
    /// control socket) run at the owner's level whatever Allow Commands says.
    pub fn as_console<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
    ) -> T {
        self.with_source_permission(4, |g| f(g, lp))
    }
    /// Runs `f` with the command-source permission at `level`, restoring the previous level on return and unwind.
    pub(in crate::game) fn with_source_permission<T>(
        &mut self,
        level: u8,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = std::mem::replace(&mut self.common.ui.registries.permission, level);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut *self)));
        self.common.ui.registries.permission = previous;
        match out {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    /// `ServerClockManager.ServerClockInstance.loadFrom`: restore the existing
    /// Overworld state when a world opens; clear the other command-state cache.
    /// The carrier store's open-time state settles here too, before the
    /// first tick and any player: a refusal fails the open.
    pub fn load_world_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> sunrise_game_data::Result<()> {
        self.common.ui.dispatcher =
            SessionDispatcher(Arc::new(sunrise_command::vanilla::session_dispatcher(
                &self.common.level.rule_registry,
                &self.common.level.enabled_features,
            )));
        self.restore_native_commands();
        // PrimaryLevelData: the difficulty comes back from level.dat's difficulty_settings.
        self.common.ui.difficulty = self.common.level.difficulty_id();
        self.load_world_clocks(lp);
        self.build_registries();
        self.common.sync_rules(&mut lp.common);
        self.carrier_world_opened(lp)
    }
    /// A server-side system message: captured, queued to the acting player, or logged.
    pub(in crate::game) fn server_system_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        text: Text,
    ) {
        assert!(
            self.is_logical_server(),
            "server_system_message called on Client role"
        );
        if let Some(capture) = self.server.chat_capture.as_mut() {
            capture.push(text);
            return;
        }
        if self.server.players.actor_conn().is_some() {
            lp.pl
                .out
                .packets
                .push(sunrise_protocol::packets::play::Clientbound::SystemChat(
                    sunrise_protocol::packets::play::SystemChat {
                        content: sunrise_sim::lan::data::component_nbt(&text.component()),
                        overlay: false,
                    },
                ));
            return;
        }
        if self.common.is_dedicated_server() {
            super::dedicated::log("INFO", &format!("System chat: {}", text.plain()));
        } else {
            log::info!("System chat: {}", text.plain());
        }
    }
    /// Command suggestions include the world's currently named random sequences.
    pub(in crate::game::server_side) fn suggestion_registries(&mut self) -> &mut Registries {
        self.common.ui.registries.random_sequences = self.server.rand_sequences.ids();
        &mut self.common.ui.registries
    }
    pub(in crate::game) fn server_block_entity_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<sunrise_core::nbt::Tag> {
        self.block_entity_nbt(lp, pos)
    }
    pub(in crate::game) fn server_send_chat_command(&mut self, _command: &str) {
        debug_assert!(false, "server never sends client chat commands");
    }
    pub(in crate::game) fn server_apply_item_splash(
        &mut self,
        splash: sunrise_sim::entities::ItemSplash,
    ) {
        if let sunrise_sim::entities::ItemSplash::Sound { at, volume, pitch } = splash {
            self.server_play_sound("minecraft:entity.generic.splash", at, volume, pitch);
        }
    }
    pub(in crate::game) fn server_level_min_y(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> i32 {
        lp.common.lv.world.shape.min_y
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::command_registries::CommandRegistriesGameExt1 as _;
