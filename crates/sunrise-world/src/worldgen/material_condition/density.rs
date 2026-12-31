//! Preliminary surface density sampling scoped to one material context.
use super::{MaterialRuleError, MaterialSurfaceQueries};
use crate::{registry::BlockStateId, worldgen::DecodeError};
use std::{collections::BTreeSet, sync::Arc};
use sunrise_core::{
    density::{DensitySampler, SampleError, SamplerContext},
    noise::{DensityVolume, Noise},
    position::BlockPos,
};

/// A lazy unit-spaced XZ plane and scalar fallback for preliminary heights.
/// Construct a fresh provider for each material context, with that world's
/// compiled preliminary-surface density root and bound sampler context.
pub struct MaterialDensitySources<S: MaterialSurfaceQueries> {
    surface: S,
    expected: DensityVolume,
    densities: Vec<BoundDensity>,
    /// Sampled volumes, shared by bindings of the same density root over the
    /// same volume.
    buffers: Vec<DensityBuffer>,
    retained_samples: usize,
    plane: DensityVolume,
    sampler: Arc<dyn DensitySampler>,
    context: SamplerContext,
    /// Dedicated cached context for `preliminary_surface` across detached columns without touching `context`.
    preliminary_context: Option<SamplerContext>,
    /// Defer eager binding volume sampling until the first read (`density_outside`).
    lazy_bindings: bool,
    buffer: Option<Vec<f32>>,
    /// Storage kept from earlier providers (`adopt_buffers`) for the volumes this one samples.
    spare: Vec<Vec<f32>>,
}
/// Sampled-volume storage a finished provider gives back (`release_into`) for the next one to sample into.
#[derive(Default)]
pub(super) struct DensityBufferPool {
    buffers: Vec<Vec<f32>>,
}
#[derive(Clone, Copy)]
enum ScalarCache {
    /// Bound at this revision; reads at it return the initial 0.0.
    Initial(i64),
    /// A queried scalar: (revision, normalized position, value).
    Value(i64, [i32; 3], f32),
}
struct BoundDensity {
    sampler: Arc<dyn DensitySampler>,
    buffer: Option<usize>,
    /// Vanilla `PrefillableDensityGetter.is2d`: the root does not use Y, so
    /// it prefills over the 2D plane and scalar reads cache per XZ column.
    two_d: bool,
    /// Vanilla's scalar cache: it starts at the bind-time update counter
    /// with value 0.0, so a miss before any context update returns 0.0
    /// without querying; after a query it keys on (revision, position).
    scalar_cache: Option<ScalarCache>,
}
impl BoundDensity {
    /// Where this binding reads `position`: its XZ column for a 2D root.
    fn key(&self, position: BlockPos) -> [i32; 3] {
        if self.two_d {
            [position.x, 0, position.z]
        } else {
            [position.x, position.y, position.z]
        }
    }
}
/// One root's values over `volume` (the 2D plane or the whole expected volume), sampled when bound,
/// or at first read when the provider defers it (`lazy_bindings`).
struct DensityBuffer {
    sampler: Arc<dyn DensitySampler>,
    /// Storage that may hold an earlier volume's values: read only once `sampled`.
    values: Vec<f32>,
    /// Whether `values` holds this `volume`'s samples.
    sampled: bool,
    volume: DensityVolume,
    /// `volume`'s minimum and sizes for a block's read; sizes are 0 until sampled and for steps other than 1 (`density_outside`).
    minimum: [i32; 3],
    sizes: [usize; 3],
}
impl DensityBuffer {
    /// `volume`, unsampled, in `values`'s storage.
    fn new(sampler: Arc<dyn DensitySampler>, values: Vec<f32>, volume: DensityVolume) -> Self {
        Self {
            sampler,
            values,
            sampled: false,
            volume,
            minimum: volume.minimum(),
            sizes: [0; 3],
        }
    }
    /// Point at `volume`, unsampled, keeping the storage.
    fn retarget(&mut self, volume: DensityVolume) {
        self.volume = volume;
        self.minimum = volume.minimum();
        self.sampled = false;
        self.sizes = [0; 3];
    }
    /// Sample `volume` into zeroed storage, as into a fresh buffer; it is read only if this succeeds.
    fn sample(&mut self, context: &mut SamplerContext) -> Result<(), SampleError> {
        self.values.clear();
        self.values.resize(self.volume.size(), 0.0);
        let sampled = self
            .sampler
            .sample_volume(context, &mut self.values, self.volume);
        self.sampled = sampled.is_ok();
        self.sizes = if self.sampled && self.volume.steps() == [1; 3] {
            self.volume.sizes()
        } else {
            [0; 3]
        };
        sampled
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    pub fn inner_mut(&mut self) -> &mut S {
        &mut self.surface
    }
    pub fn sampler_context_mut(&mut self) -> &mut SamplerContext {
        &mut self.context
    }
    /// Re-target lazy per-cell bindings and keep the sampled preliminary plane when `plane` is unchanged.
    pub fn retarget_lazy(
        &mut self,
        position: [i32; 3],
        plane: DensityVolume,
    ) -> Result<(), DecodeError> {
        let volume = DensityVolume::new([1; 3], position, [1; 3])
            .map_err(|_| DecodeError::Field("material density volume"))?;
        self.expected = volume;
        if self.plane != plane {
            self.plane = plane;
            self.spare.extend(self.buffer.take());
            if let Some(ctx) = &mut self.preliminary_context {
                ctx.clear_caches();
            }
        }
        for bound in &mut self.densities {
            bound.scalar_cache = None;
        }
        for out in &mut self.buffers {
            out.retarget(volume);
        }
        Ok(())
    }
    /// Re-target the per-cell bindings to one block. A carver reuses one worker
    /// across every restored dirt block, so the 1×1×1 volumes the bindings and
    /// the preliminary plane sample must follow the cell; the compiled rule is
    /// kept.
    pub fn retarget(&mut self, position: [i32; 3]) -> Result<(), DecodeError> {
        let volume = DensityVolume::new([1; 3], position, [1; 3])
            .map_err(|_| DecodeError::Field("material density volume"))?;
        let plane = DensityVolume::new([1; 3], [position[0], 0, position[2]], [1; 3])
            .map_err(|_| DecodeError::Field("material preliminary plane"))?;
        self.expected = volume;
        self.plane = plane;
        // The plane is sampled lazily at the new x/z.
        self.spare.extend(self.buffer.take());
        for bound in &mut self.densities {
            bound.scalar_cache = None;
        }
        // Each buffer is first bound by the root it holds, so this is binding order.
        for out in &mut self.buffers {
            out.retarget(volume);
            out.sample(&mut self.context)?;
        }
        Ok(())
    }
    pub fn into_parts(self) -> (S, SamplerContext) {
        (self.surface, self.context)
    }
    /// Sample this provider's volumes into storage `pool` kept from an earlier one.
    pub(super) fn adopt_buffers(&mut self, pool: &mut DensityBufferPool) {
        self.spare.append(&mut pool.buffers);
    }
    /// `into_parts`, leaving every volume's storage in `pool` (in place of what it held) for the next provider.
    pub(super) fn release_into(self, pool: &mut DensityBufferPool) -> (S, SamplerContext) {
        let mut buffers = self.spare;
        buffers.extend(self.buffer);
        buffers.extend(self.buffers.into_iter().map(|out| out.values));
        pool.buffers = buffers;
        (self.surface, self.context)
    }
    pub fn new(
        surface: S,
        expected: DensityVolume,
        sampler: Arc<dyn DensitySampler>,
        context: SamplerContext,
    ) -> Result<Self, DecodeError> {
        let [sx, _, sz] = expected.sizes();
        // Bound retained allocation. Normal chunk planes contain 256 samples.
        if sx * sz > 1 << 20 {
            return Err(DecodeError::Field("material preliminary plane size"));
        }
        let [x, _, z] = expected.minimum();
        let [dx, _, dz] = expected.steps();
        let plane = DensityVolume::new([sx as i32, 1, sz as i32], [x, 0, z], [dx, 1, dz])
            .map_err(|_| DecodeError::Field("material preliminary plane"))?;
        Ok(Self {
            surface,
            expected,
            densities: Vec::new(),
            buffers: Vec::new(),
            retained_samples: 0,
            plane,
            sampler,
            context,
            preliminary_context: None,
            lazy_bindings: false,
            buffer: None,
            spare: Vec::new(),
        })
    }
    /// Like [`Self::new`], deferring eager single-cell bindings until first read with a cached preliminary context.
    pub fn new_lazy(
        surface: S,
        expected: DensityVolume,
        plane: DensityVolume,
        sampler: Arc<dyn DensitySampler>,
    ) -> Result<Self, DecodeError> {
        let [sx, _, sz] = plane.sizes();
        if sx * sz > 1 << 20 {
            return Err(DecodeError::Field("material preliminary plane size"));
        }
        Ok(Self {
            surface,
            expected,
            densities: Vec::new(),
            buffers: Vec::new(),
            retained_samples: 0,
            plane,
            sampler,
            context: SamplerContext::default(),
            preliminary_context: Some(SamplerContext::cached()),
            lazy_bindings: true,
            buffer: None,
            spare: Vec::new(),
        })
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    fn bind(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
    ) -> Result<usize, DecodeError> {
        // Vanilla `PrefillableDensityGetter`: a 2D root prefills over the
        // 2D plane, a 3D root over the whole expected volume. One getter
        // per root and axes is shared by every compile in this context.
        let volume = if two_d { self.plane } else { self.expected };
        if let Some(index) = self
            .densities
            .iter()
            .position(|bound| Arc::ptr_eq(&bound.sampler, &sampler) && bound.two_d == two_d)
        {
            if eager && self.densities[index].buffer.is_none() {
                if volume.size() > 1 << 20 || self.retained_samples + volume.size() > 1 << 24 {
                    return Err(DecodeError::Field("material density storage bound"));
                }
                let (buffer, sampled) = self.prefill(&sampler, volume);
                // Vanilla assigns the prefill buffer before sampling, so a
                // failed prefill stays registered.
                self.densities[index].buffer = Some(buffer);
                sampled?;
            }
            return Ok(index);
        }
        if self.densities.len() >= 32768
            || (eager
                && (volume.size() > 1 << 20 || self.retained_samples + volume.size() > 1 << 24))
        {
            return Err(DecodeError::Field("material density storage bound"));
        }
        let (buffer, sampled) = if eager {
            let (buffer, sampled) = self.prefill(&sampler, volume);
            (Some(buffer), sampled)
        } else {
            (None, Ok(()))
        };
        let index = self.densities.len();
        self.densities.push(BoundDensity {
            sampler,
            buffer,
            two_d,
            scalar_cache: Some(ScalarCache::Initial(revision)),
        });
        sampled?;
        Ok(index)
    }
    /// A buffer of `sampler` over `volume`, sampled now unless `lazy_bindings` defers it to the
    /// first read; registered even when sampling fails (a failed sample is never read).
    fn prefill(
        &mut self,
        sampler: &Arc<dyn DensitySampler>,
        volume: DensityVolume,
    ) -> (usize, Result<(), SampleError>) {
        let values = self.spare.pop().unwrap_or_default();
        let mut out = DensityBuffer::new(Arc::clone(sampler), values, volume);
        let sampled = if self.lazy_bindings {
            Ok(())
        } else {
            out.sample(&mut self.context)
        };
        self.retained_samples += volume.size();
        self.buffers.push(out);
        (self.buffers.len() - 1, sampled)
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    /// `density` where the block is not among sampled values: a buffer not
    /// yet sampled is sampled at its first read (a failed sample leaves it
    /// unsampled), and a position outside the binding's volume, or a binding
    /// without one, is sampled alone, cached like vanilla's scalar getter
    /// (per XZ column for 2D roots, per block for 3D roots).
    #[cold]
    #[inline(never)]
    fn density_outside(
        &mut self,
        index: usize,
        position: BlockPos,
        revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        let source = &self.densities[index];
        let key = source.key(position);
        if let Some(buffer) = source.buffer {
            let out = &mut self.buffers[buffer];
            if let Some(at) = block_index(out.volume, key) {
                if !out.sampled {
                    out.sample(&mut self.context)?;
                }
                return Ok(out.values[at]);
            }
        }
        let previous = match source.scalar_cache {
            Some(ScalarCache::Initial(initial)) if initial == revision => return Ok(0.0),
            Some(ScalarCache::Value(cached_revision, cached_key, value))
                if cached_revision == revision && cached_key == key =>
            {
                return Ok(value);
            }
            Some(ScalarCache::Value(_, _, value)) => value,
            _ => 0.0,
        };
        // Vanilla stamps the getter before sampling, so a throwing read
        // leaves the previous value cached at the new revision.
        self.densities[index].scalar_cache = Some(ScalarCache::Value(revision, key, previous));
        let sampler = self.densities[index].sampler.clone();
        let value =
            sampler.sample_value(&mut self.context, [position.x, position.y, position.z])?;
        self.densities[index].scalar_cache = Some(ScalarCache::Value(revision, key, value));
        Ok(value)
    }
}
impl<S: MaterialSurfaceQueries> MaterialSurfaceQueries for MaterialDensitySources<S> {
    fn bind_density(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
    ) -> Result<usize, DecodeError> {
        self.bind(sampler, eager, false, i64::MIN + 1)
    }
    fn bind_density_rows(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
    ) -> Result<usize, DecodeError> {
        self.bind(sampler, eager, two_d, revision)
    }
    #[inline]
    fn density(
        &mut self,
        index: usize,
        position: BlockPos,
        revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        let source = self
            .densities
            .get(index)
            .ok_or(MaterialRuleError::MissingDensityProvider)?;
        if let Some(buffer) = source.buffer {
            let rows = &self.buffers[buffer];
            let [kx, ky, kz] = source.key(position);
            let [sx, sy, sz] = rows.sizes;
            let x = kx.wrapping_sub(rows.minimum[0]) as u32 as usize;
            let y = ky.wrapping_sub(rows.minimum[1]) as u32 as usize;
            let z = kz.wrapping_sub(rows.minimum[2]) as u32 as usize;
            if x < sx
                && y < sy
                && z < sz
                && let Some(value) = rows.values.get(y + (z + x * sz) * sy)
            {
                return Ok(*value);
            }
        }
        self.density_outside(index, position, revision)
    }
    fn preliminary_surface(&mut self, position: BlockPos) -> Result<f32, MaterialRuleError> {
        let position = [position.x, 0, position.z];
        let packable = self.plane.minimum()[0] >= -33_554_400
            && self.plane.maximum()[0] <= 33_554_400
            && self.plane.minimum()[2] >= -33_554_400
            && self.plane.maximum()[2] <= 33_554_400;
        let context = if packable {
            self.preliminary_context
                .as_mut()
                .unwrap_or(&mut self.context)
        } else {
            &mut self.context
        };
        if let Some(index) = self.plane.index_of_block(position) {
            if self.buffer.is_none() {
                let mut values = self.spare.pop().unwrap_or_default();
                values.clear();
                values.resize(self.plane.size(), 0.0);
                // Retain the allocation and partial writes if sampling fails.
                let buffer = self.buffer.insert(values);
                self.sampler.sample_volume(context, buffer, self.plane)?;
            }
            Ok(self.buffer.as_ref().unwrap()[index])
        } else {
            Ok(self.sampler.sample_value(context, position)?)
        }
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        self.surface.possible_biomes()
    }
    fn biome(&mut self, position: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        self.surface.biome(position)
    }
    fn biome_id(&mut self, position: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        self.surface.biome_id(position)
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        self.surface.biome_index(name)
    }
    fn melts_frozen_ocean(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        self.surface.melts_frozen_ocean(biome, position, sea_level)
    }
    fn cold_enough_to_snow(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        self.surface.cold_enough_to_snow(biome, position, sea_level)
    }
    fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        self.surface.bind_noise(name)
    }
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        self.surface.surface_depth(x, z)
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        self.surface.surface_secondary(x, z)
    }
    fn band(&mut self, position: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        self.surface.band(position)
    }
}

/// `DensityVolume::index_of_block` without its per-axis divisions for the
/// unit-step volumes the material stage samples (one or two lookups per block).
#[inline]
fn block_index(volume: DensityVolume, position: [i32; 3]) -> Option<usize> {
    if volume.steps() != [1; 3] {
        return volume.index_of_block(position);
    }
    let [mx, my, mz] = volume.minimum();
    let [sx, sy, sz] = volume.sizes();
    let x = position[0].wrapping_sub(mx) as u32 as usize;
    let y = position[1].wrapping_sub(my) as u32 as usize;
    let z = position[2].wrapping_sub(mz) as u32 as usize;
    (x < sx && y < sy && z < sz).then(|| y + (z + x * sz) * sy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_core::density::SampleError;

    struct Surface;
    impl MaterialSurfaceQueries for Surface {
        fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
            0
        }
        fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
            0.0
        }
    }
    /// Position-dependent values; counts bulk samples.
    #[derive(Debug, Default)]
    struct Counted(AtomicUsize);
    impl DensitySampler for Counted {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            for z in 0..volume.sizes()[2] {
                for x in 0..volume.sizes()[0] {
                    for y in 0..volume.sizes()[1] {
                        let [mx, my, mz] = volume.minimum();
                        let p = [mx + x as i32, my + y as i32, mz + z as i32];
                        buffer[volume.index([x, y, z]).unwrap()] = self.sample_value(context, p)?;
                    }
                }
            }
            Ok(())
        }
    }
    fn sources() -> MaterialDensitySources<Surface> {
        let volume = DensityVolume::new([16, 24, 16], [32, -64, -16], [1; 3]).unwrap();
        MaterialDensitySources::new(
            Surface,
            volume,
            Arc::new(Counted::default()),
            SamplerContext::default(),
        )
        .unwrap()
    }

    #[test]
    fn eager_bindings_of_one_root_share_a_single_sample() {
        let mut sources = sources();
        let shared = Arc::new(Counted::default());
        let other = Arc::new(Counted::default());
        let a = sources.bind_density(shared.clone(), true).unwrap();
        let lazy = sources.bind_density(shared.clone(), false).unwrap();
        let b = sources.bind_density(shared.clone(), true).unwrap();
        let c = sources.bind_density(other.clone(), true).unwrap();
        assert_eq!(shared.0.load(Ordering::Relaxed), 1);
        assert_eq!(other.0.load(Ordering::Relaxed), 1);
        // One getter per root: the lazy and second eager binds reuse `a`.
        assert_eq!([a, lazy, b, c], [0, 0, 0, 1]);
        for p in [[32, -64, -16], [47, -41, -1], [40, -50, -9], [48, 0, 0]] {
            let position = BlockPos::new(p[0], p[1], p[2]);
            let expected = (p[0] * 10_000 + p[1] * 100 + p[2]) as f32;
            for index in [a, lazy, b, c] {
                assert_eq!(sources.density(index, position, 0).unwrap(), expected);
            }
        }
        assert_eq!(shared.0.load(Ordering::Relaxed), 1);
    }

    /// Records the volumes it is asked for; values as `Counted`'s.
    #[derive(Debug, Default)]
    struct Recorded(std::sync::Mutex<Vec<DensityVolume>>);
    impl DensitySampler for Recorded {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.lock().unwrap().push(volume);
            let ([mx, my, mz], [dx, dy, dz]) = (volume.minimum(), volume.steps());
            for z in 0..volume.sizes()[2] {
                for x in 0..volume.sizes()[0] {
                    for y in 0..volume.sizes()[1] {
                        let p = [mx + x as i32 * dx, my + y as i32 * dy, mz + z as i32 * dz];
                        buffer[volume.index([x, y, z]).unwrap()] = self.sample_value(context, p)?;
                    }
                }
            }
            Ok(())
        }
    }

    /// Counts scalar samples; values as `Counted`'s.
    #[derive(Debug, Default)]
    struct ScalarCounted(AtomicUsize);
    impl DensitySampler for ScalarCounted {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
    }

    #[test]
    fn ore_bindings_prefill_like_prefillable_density_getter() {
        let chunk = DensityVolume::new([16, 115, 16], [32, -64, -16], [1; 3]).unwrap();
        let plane = DensityVolume::new([16, 1, 16], [32, 0, -16], [1; 3]).unwrap();
        let mut sources = MaterialDensitySources::new(
            Surface,
            chunk,
            Arc::new(Counted::default()),
            SamplerContext::default(),
        )
        .unwrap();
        // Eager 2D bindings prefill the plane at bind; eager 3D bindings
        // prefill the whole expected volume.
        let two_d = Arc::new(Recorded::default());
        let a = sources
            .bind_density_rows(two_d.clone(), true, true, 0)
            .unwrap();
        assert_eq!(*two_d.0.lock().unwrap(), [plane]);
        let three_d = Arc::new(Recorded::default());
        let b = sources
            .bind_density_rows(three_d.clone(), true, false, 0)
            .unwrap();
        assert_eq!(*three_d.0.lock().unwrap(), [chunk]);
        for p in [[32, -64, -16], [47, 50, -1], [40, 7, -9], [48, 0, 0]] {
            let position = BlockPos::new(p[0], p[1], p[2]);
            assert_eq!(
                sources.density(b, position, 1).unwrap(),
                (p[0] * 10_000 + p[1] * 100 + p[2]) as f32,
                "{p:?}"
            );
        }
        // The 2D plane reads at y=0 whatever the block's y.
        assert_eq!(
            sources.density(a, BlockPos::new(40, 50, -9), 0).unwrap(),
            399_991.0f32
        );
        assert_eq!(two_d.0.lock().unwrap().len(), 1);
        // Lazy bindings never prefill; scalar reads cache per XZ column
        // for 2D roots and per block for 3D roots.
        let lazy2d = Arc::new(ScalarCounted::default());
        let c = sources
            .bind_density_rows(lazy2d.clone(), false, true, 0)
            .unwrap();
        assert_eq!(
            sources.density(c, BlockPos::new(40, 7, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(
            sources.density(c, BlockPos::new(40, 50, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(lazy2d.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            sources.density(c, BlockPos::new(41, 7, -9), 2).unwrap(),
            410_691.0f32
        );
        assert_eq!(lazy2d.0.load(Ordering::Relaxed), 2);
        let lazy3d = Arc::new(ScalarCounted::default());
        let d = sources
            .bind_density_rows(lazy3d.clone(), false, false, 0)
            .unwrap();
        assert_eq!(
            sources.density(d, BlockPos::new(40, 7, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(
            sources.density(d, BlockPos::new(40, 50, -9), 2).unwrap(),
            404_991.0f32
        );
        assert_eq!(
            sources.density(d, BlockPos::new(40, 50, -9), 2).unwrap(),
            404_991.0f32
        );
        assert_eq!(lazy3d.0.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn other_steps_bindings_prefill_their_planes_or_lattices_when_bound() {
        // A 3 x 2 x 3 lattice of 4 x 8 x 4 cells: y -5 and 3.
        let lattice = DensityVolume::new([3, 2, 3], [-10, -5, -15], [4, 8, 4]).unwrap();
        let plane = DensityVolume::new([3, 1, 3], [-10, 0, -15], [4, 1, 4]).unwrap();
        for (two_d, volume) in [(false, lattice), (true, plane)] {
            let mut sources = MaterialDensitySources::new(
                Surface,
                lattice,
                Arc::new(Counted::default()),
                SamplerContext::default(),
            )
            .unwrap();
            let vein = Arc::new(Recorded::default());
            let index = sources
                .bind_density_rows(vein.clone(), true, two_d, 0)
                .unwrap();
            assert_eq!(*vein.0.lock().unwrap(), [volume], "two_d={two_d}");
            // On the lattice, between its points and outside it. A 2D root
            // reads its plane at y=0 on the lattice and scalars elsewhere.
            for p in [
                [-10, -5, -15],
                [-2, 3, -7],
                [-6, 3, -11],
                [-9, -5, -15],
                [0, 0, 0],
            ] {
                let on_plane =
                    two_d && (p[0] + 10i32).rem_euclid(4) == 0 && (p[2] + 15i32).rem_euclid(4) == 0;
                let y = if on_plane { 0 } else { p[1] };
                let expected = (p[0] * 10_000 + y * 100 + p[2]) as f32;
                let position = BlockPos::new(p[0], p[1], p[2]);
                assert_eq!(
                    sources.density(index, position, 1).unwrap(),
                    expected,
                    "{p:?}"
                );
            }
            assert_eq!(vein.0.lock().unwrap().len(), 1, "two_d={two_d}");
        }
    }

    #[test]
    fn storage_kept_from_an_earlier_chunk_is_resampled_for_its_own() {
        let mut pool = DensityBufferPool::default();
        let (vein, whole) = (Arc::new(Counted::default()), Arc::new(Counted::default()));
        let origins = [[32, -64, -16], [48, -64, -16], [-80, -64, 96]];
        for (chunk, origin) in origins.into_iter().enumerate() {
            let volume = DensityVolume::new([16, 115, 16], origin, [1; 3]).unwrap();
            let mut sources = MaterialDensitySources::new(
                Surface,
                volume,
                Arc::new(Counted::default()),
                SamplerContext::default(),
            )
            .unwrap();
            sources.adopt_buffers(&mut pool);
            let rows = sources
                .bind_density_rows(vein.clone(), true, false, 0)
                .unwrap();
            let all = sources.bind_density(whole.clone(), true).unwrap();
            let out = &sources.buffers[sources.densities[rows].buffer.unwrap()];
            assert!(out.sampled, "{chunk}");
            let [x, _, z] = origin;
            for (index, y) in [(rows, 0), (rows, 50), (rows, 17), (all, -64), (all, 50)] {
                for (dx, dz) in [(0, 0), (15, 15), (8, 3)] {
                    let position = BlockPos::new(x + dx, y, z + dz);
                    let expected = ((x + dx) * 10_000 + y * 100 + z + dz) as f32;
                    assert_eq!(sources.density(index, position, 0).unwrap(), expected);
                }
            }
            assert_eq!(vein.0.load(Ordering::Relaxed), chunk + 1);
            assert_eq!(whole.0.load(Ordering::Relaxed), chunk + 1);
            sources.release_into(&mut pool);
            // The pool holds this provider's storage, not every chunk's.
            assert_eq!(pool.buffers.len(), 2);
        }
    }

    /// Fills its buffer with a wrong value and fails the first time; then as `Counted`.
    #[derive(Debug, Default)]
    struct FailsOnce(AtomicUsize);
    impl DensitySampler for FailsOnce {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Counted::default().sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                buffer.fill(-7.0);
                return Err(SampleError::RecursiveCache);
            }
            Counted::default().sample_volume(context, buffer, volume)
        }
    }

    /// A provider that defers its bindings samples them at the first read; a failed sample is
    /// sampled again at the next read instead of being read.
    #[test]
    fn a_failed_sample_is_never_read() {
        let chunk = DensityVolume::new([16, 115, 16], [32, -64, -16], [1; 3]).unwrap();
        let plane = DensityVolume::new([16, 1, 16], [32, 0, -16], [1; 3]).unwrap();
        let mut sources =
            MaterialDensitySources::new_lazy(Surface, chunk, plane, Arc::new(Counted::default()))
                .unwrap();
        let rows = sources
            .bind_density_rows(Arc::new(FailsOnce::default()), true, false, 0)
            .unwrap();
        let position = BlockPos::new(40, 20, -9);
        assert_eq!(
            sources.density(rows, position, 0),
            Err(MaterialRuleError::Density(SampleError::RecursiveCache))
        );
        assert_eq!(sources.density(rows, position, 0).unwrap(), 401_991.0);
    }

    #[test]
    fn block_index_matches_index_of_block() {
        let unit = DensityVolume::new([16, 24, 16], [i32::MAX - 7, -64, -16], [1; 3]).unwrap();
        let strided = DensityVolume::new([5, 3, 5], [-8, -64, 0], [4, 8, 4]).unwrap();
        for volume in [unit, strided] {
            let [mx, my, mz] = volume.minimum();
            for dx in [-1, 0, 1, 4, 7, 8, 15, 16, 17, 20] {
                for dy in [-9, -1, 0, 8, 16, 23, 24] {
                    for dz in [-1, 0, 3, 15, 16, 20] {
                        let p = [
                            mx.wrapping_add(dx),
                            my.wrapping_add(dy),
                            mz.wrapping_add(dz),
                        ];
                        assert_eq!(block_index(volume, p), volume.index_of_block(p), "{p:?}");
                    }
                }
            }
            for p in [
                [i32::MIN, 0, 0],
                [i32::MAX, i32::MAX, i32::MAX],
                [0, i32::MIN, 0],
            ] {
                assert_eq!(block_index(volume, p), volume.index_of_block(p), "{p:?}");
            }
        }
    }
}
