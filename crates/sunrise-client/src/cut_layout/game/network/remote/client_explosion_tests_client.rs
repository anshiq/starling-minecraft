use crate::game::client_side::native_hotbar_slot::hotbar_slot_tests::logged_in;
use crate::game::remote::tests::client_explosion_tests::registry_id;
use crate::game::remote::tests::client_explosion_tests::roundtrip;
use crate::game::remote::tests::client_explosion_tests::with_isolated_client;
use sunrise_level::particle_options::ParticleType;
use sunrise_sim::store::entity_store::SyncBits;
use {
    sunrise_core::geometry::Vec3, sunrise_protocol::packets::play,
    sunrise_protocol::packets::play::Clientbound as C,
};

/// 26.4's `ClientboundExplodePacket` carries no push (the server sends a player's as a
/// `ClientboundAddEntityMotionPacket`): the blast leaves the player's motion as it was and still
/// plays its sound and scatters its particles.
#[test]
#[ignore = "daily"]
fn explosion_plays_its_effects_and_leaves_motion_alone() {
    with_isolated_client(
        "cut_layout::game::client_side::remote_client::tests::client_explosion_tests::explosion_plays_its_effects_and_leaves_motion_alone",
        |game| {
            game.with_here(|game, lp| {
            let _reader = logged_in(game, lp);
            game.client.streaming.insert_remote(
                &mut lp.common.lv.world,
                sunrise_level::chunk::Chunk::empty(0, 0),
            );
            game.client.particles.0.particle_level = 0;
            game.client.particles.0.seed_randoms(719, 11, 12);
            game.client.particles.0.seed_particle_randoms(719);
            let center = [8.5, 65.0, 8.5];
            game.client.particles.0.camera = center;
            let particle = |key| sunrise_protocol::entity_data::Particle {
                id: registry_id(game, "minecraft:particle_type", key),
                data: None,
            };
            let explosion = play::Explode {
                center,
                radius: 2.0,
                block_count: 4,
                particle: Some(particle("minecraft:explosion")),
                block_particles: vec![play::ExplosionParticle {
                    particle: particle("minecraft:smoke"),
                    scaling: 1.0,
                    speed: 0.25,
                    weight: 1,
                }],
                sound: Some((0, Some(("minecraft:entity.generic.explode".into(), None)))),
            };
            let start = [2.0_f64, -0.0, 1.5];
            game.client.particles.0.clear();
            game.client.audio.0.capture = Some(Vec::new());
            let player = lp.common.pl.player.as_mut().unwrap();
            let [x, y, z] = start;
            player.velocity = Vec3::new(x, y, z);
            player.sync.remove(SyncBits::NEEDS);
            let packet = roundtrip(C::Explode(explosion.clone()));
            let C::Explode(decoded) = &packet else {
                unreachable!()
            };
            assert_eq!(decoded, &explosion);
            game.handle_packet(lp, packet).unwrap();
            let player = lp.common.pl.player.as_ref().unwrap();
            let Vec3 { x, y, z } = player.velocity;
            assert_eq!([x, y, z].map(f64::to_bits), start.map(f64::to_bits));
            assert!(!player.sync.contains(SyncBits::NEEDS));
            let sound = &game.client.audio.0.capture.as_ref().unwrap()[..];
            assert!(
                matches!(sound, [sound] if sound.event == "minecraft:entity.generic.explode" && sound.position == center)
            );
            assert!(game.client.particles.0.pending_len() > 0);
            game.tick_particle_engine(lp);
            assert!(
                game.client
                    .particles
                    .0
                    .live()
                    .any(|p| p.ty == ParticleType::Explosion)
            );
            assert!(
                game.client
                    .particles
                    .0
                    .live()
                    .any(|p| p.ty == ParticleType::Smoke)
            );
        })
        },
    );
}
