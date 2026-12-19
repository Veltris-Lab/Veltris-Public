//! Economic GPU mining backend.
//!
//! Uses canonical economic block headers and the existing
//! VeltrisHash consensus implementation.
//!
//! GPU-generated solutions must be verified by Rust consensus
//! before they are submitted to the blockchain.

/// Most nonces one GPU batch may hold; mirrors `VH_ECON_MAX_BATCH` in
/// `cuda/veltrishash.cu`, which sizes the finish-kernel launch.
const GPU_MAX_BATCH: u32 = 128;

/// GPU/CPU disagreements one [`grind_gpu`] call tolerates before it stops
/// trusting the device. One can be a transient fault (an unstable overclock, a
/// bit flip); repeated ones mean the GPU's digests cannot be relied on.
const MAX_GPU_MISMATCHES: u32 = 3;

/// One GPU digest in every this many batches (and always in the first) is
/// re-hashed on the CPU even when it is not a solution, so a device that
/// silently computes wrong digests — and so would never report a block — is
/// caught. At full parameters this costs well under 1% of mining time.
const SAMPLE_EVERY_BATCHES: u64 = 16;

// CUDA is enabled by build.rs when the native backend compiles.
#[cfg(cuda)]
unsafe extern "C" {
    fn vh_cuda_economic_context_create(
        max_count: u32,
        scratchpad_bytes: u64,
        out_context: *mut *mut std::ffi::c_void,
    ) -> i32;

    fn vh_cuda_economic_context_hash(
        context: *mut std::ffi::c_void,
        network_magic: u32,
        header92: *const u8,
        nonce_start: u64,
        count: u32,
        iterations: u32,
        out_digests: *mut u8,
    ) -> i32;

    fn vh_cuda_economic_context_destroy(context: *mut std::ffi::c_void);
    fn vh_cuda_hash_seed(
        seed: *const u8,
        scratchpad_bytes: u64,
        iterations: u32,
        out_digest: *mut u8,
    ) -> i32;
}

/// Owns reusable CUDA allocations for economic mining.
///
/// Not Send or Sync: the context must not be shared across threads.
#[cfg(cuda)]
pub struct GpuEconomicContext {
    handle: std::ptr::NonNull<std::ffi::c_void>,
    max_count: u32,
    params: crate::veltrishash::VeltrisHashParams,
    _not_send_sync: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(cuda)]
impl GpuEconomicContext {
    pub fn new(
        max_count: u32,
        params: &crate::veltrishash::VeltrisHashParams,
    ) -> Result<Self, String> {
        if max_count == 0 || max_count > GPU_MAX_BATCH {
            return Err(format!(
                "GPU context batch size must be 1..={GPU_MAX_BATCH}"
            ));
        }

        let scratchpad_bytes = u64::try_from(params.scratchpad_bytes)
            .map_err(|_| "scratchpad size exceeds u64".to_string())?;

        let mut raw = std::ptr::null_mut();

        let rc = unsafe { vh_cuda_economic_context_create(max_count, scratchpad_bytes, &mut raw) };

        if rc != 0 {
            return Err(format!("CUDA context creation failed with code {rc}"));
        }

        let handle = std::ptr::NonNull::new(raw)
            .ok_or_else(|| "CUDA returned a null context".to_string())?;

        Ok(Self {
            handle,
            max_count,
            params: params.clone(),
            _not_send_sync: std::marker::PhantomData,
        })
    }
}
#[cfg(cuda)]
impl GpuEconomicContext {
    pub fn hash_batch(
        &mut self,
        network_magic: u32,
        serialized_header: &[u8; crate::header::HEADER_LEN],
        start_nonce: u64,
        count: u32,
    ) -> Result<Vec<[u8; 32]>, String> {
        if count == 0 || count > self.max_count {
            return Err("GPU batch count exceeds context capacity".to_string());
        }

        if start_nonce.checked_add(u64::from(count - 1)).is_none() {
            return Err("GPU batch nonce range overflows u64".to_string());
        }

        if self.params.iterations == 0 {
            return Err("GPU iterations must be greater than zero".to_string());
        }

        let mut digests = vec![[0u8; 32]; count as usize];

        let rc = unsafe {
            vh_cuda_economic_context_hash(
                self.handle.as_ptr(),
                network_magic,
                serialized_header.as_ptr(),
                start_nonce,
                count,
                self.params.iterations,
                digests.as_mut_ptr().cast::<u8>(),
            )
        };

        if rc != 0 {
            return Err(format!("CUDA context hashing failed with code {rc}"));
        }

        Ok(digests)
    }
}
#[cfg(cuda)]
impl Drop for GpuEconomicContext {
    fn drop(&mut self) {
        unsafe {
            vh_cuda_economic_context_destroy(self.handle.as_ptr());
        }
    }
}
/// Hash a canonical economic consensus seed using CUDA.
///
/// Returns an error if CUDA is unavailable or the device fails.
/// Does not perform nonce searching or submit blocks.
pub fn hash_seed_gpu(
    seed: &[u8; 32],
    params: &crate::veltrishash::VeltrisHashParams,
) -> Result<[u8; 32], String> {
    #[cfg(cuda)]
    {
        let scratchpad_bytes = u64::try_from(params.scratchpad_bytes)
            .map_err(|_| "scratchpad size exceeds u64".to_string())?;

        let mut digest = [0u8; 32];

        let rc = unsafe {
            vh_cuda_hash_seed(
                seed.as_ptr(),
                scratchpad_bytes,
                params.iterations,
                digest.as_mut_ptr(),
            )
        };

        if rc != 0 {
            return Err(format!("CUDA hashing failed with code {rc}"));
        }

        Ok(digest)
    }

    #[cfg(not(cuda))]
    {
        let _ = (seed, params);
        Err("CUDA backend is not available in this build".to_string())
    }
}

/// Hash a canonical economic block header using CUDA.
///
/// Seed = BLAKE3(network_magic_LE || canonical_header_bytes).
/// This matches block_validation::header_pow_hash.
pub fn header_pow_hash_gpu(
    network_magic: u32,
    serialized_header: &[u8; crate::header::HEADER_LEN],
    params: &crate::veltrishash::VeltrisHashParams,
) -> Result<[u8; 32], String> {
    let mut preimage = [0u8; 4 + crate::header::HEADER_LEN];

    preimage[..4].copy_from_slice(&network_magic.to_le_bytes());
    preimage[4..].copy_from_slice(serialized_header);

    let seed = *blake3::hash(&preimage).as_bytes();

    hash_seed_gpu(&seed, params)
}

/// Check an economic block nonce using GPU hashing.
///
/// Returns the valid digest if it meets the full consensus target.
/// GPU results are independently verified by the Rust CPU implementation.
pub fn check_nonce_gpu(
    template: &crate::block_template::MiningTemplate,
    nonce: u64,
) -> Result<Option<[u8; 32]>, String> {
    let header = template.header_with_nonce(nonce);
    let serialized = header.serialize();

    let gpu_hash = header_pow_hash_gpu(template.network_magic, &serialized, &template.pow_params)?;

    if !crate::pow_compare::hash_meets_target(&gpu_hash, template.target) {
        return Ok(None);
    }

    // Independently verify every candidate before accepting it.
    let cpu_hash = template.pow_hash(nonce);

    if gpu_hash != cpu_hash {
        return Err("GPU/CPU consensus hash mismatch".to_string());
    }

    if !crate::pow_compare::hash_meets_target(&cpu_hash, template.target) {
        return Err("CPU consensus rejected GPU candidate".to_string());
    }

    Ok(Some(cpu_hash))
}

/// Search a bounded range of economic nonces using CUDA.
///
/// Uses the canonical header, full 256-bit target, and CPU
/// verification of every successful GPU candidate.
pub fn grind_gpu(
    template: &crate::block_template::MiningTemplate,
    start_nonce: u64,
    max_hashes: u64,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<crate::block_template::GrindOutcome, String> {
    use crate::block_template::GrindOutcome;
    use std::sync::atomic::Ordering;

    if max_hashes == 0 {
        return Ok(GrindOutcome::Exhausted { hashes: 0 });
    }

    if stop.load(Ordering::Relaxed) {
        return Ok(GrindOutcome::Interrupted { hashes: 0 });
    }

    let batch_size = (256usize * 1024 * 1024)
        .checked_div(template.pow_params.scratchpad_bytes)
        .unwrap_or(0)
        .min(GPU_MAX_BATCH as usize) as u32;

    if batch_size == 0 {
        return Err("GPU scratchpad exceeds context memory limit".to_string());
    }

    #[cfg(cuda)]
    let mut context = Some(GpuEconomicContext::new(batch_size, &template.pow_params)?);

    let mut nonce = start_nonce;
    let mut hashes = 0u64;
    let mut batches = 0u64;
    let mut mismatches = 0u32;

    while hashes < max_hashes {
        if stop.load(Ordering::Relaxed) {
            return Ok(GrindOutcome::Interrupted { hashes });
        }

        let remaining = max_hashes - hashes;
        let until_wrap = u64::MAX - nonce;
        let count = remaining.min(u64::from(batch_size)).min(until_wrap.max(1)) as u32;

        let header = template.header_with_nonce(nonce).serialize();

        #[cfg(cuda)]
        let digests = context
            .as_mut()
            .expect("GPU context must exist while mining")
            .hash_batch(template.network_magic, &header, nonce, count)?;

        #[cfg(not(cuda))]
        let digests = hash_nonce_batch_gpu(
            template.network_magic,
            &header,
            nonce,
            count,
            &template.pow_params,
        )?;

        if digests.len() != count as usize {
            return Err(format!(
                "GPU returned {} digests for a batch of {count}",
                digests.len()
            ));
        }

        let sample = batches % SAMPLE_EVERY_BATCHES == 0;
        batches += 1;
        if let Some((index, hash)) = screen_batch(
            &digests,
            nonce,
            sample,
            template.target,
            |n| template.pow_hash(n),
            &mut mismatches,
        )? {
            return Ok(GrindOutcome::Found {
                nonce: nonce + index as u64,
                hash,
                hashes: hashes + index as u64 + 1,
            });
        }

        hashes += u64::from(count);
        nonce = nonce.wrapping_add(u64::from(count));
    }

    Ok(GrindOutcome::Exhausted { hashes })
}

/// Verify one batch of GPU digests for nonces `first_nonce..` against the CPU,
/// which is authoritative. Returns the index and CPU digest of the first nonce
/// the CPU accepts, if any.
///
/// A GPU digest that claims a solution is always re-hashed on the CPU: a valid
/// CPU digest is a found block even if the GPU's digest differed, and a GPU
/// false positive is counted rather than ending the search. With `sample`, the
/// first digest is also checked when it is not a solution. Each disagreement
/// adds to `mismatches`; reaching [`MAX_GPU_MISMATCHES`] is an error.
fn screen_batch(
    digests: &[[u8; 32]],
    first_nonce: u64,
    sample: bool,
    target: crate::u256::U256,
    cpu_hash: impl Fn(u64) -> [u8; 32],
    mismatches: &mut u32,
) -> Result<Option<(usize, [u8; 32])>, String> {
    let mut disagree = |nonce: u64| -> Result<(), String> {
        *mismatches += 1;
        if *mismatches >= MAX_GPU_MISMATCHES {
            return Err(format!(
                "GPU digests disagreed with the CPU {} times (last at nonce {nonce}); \
                 the GPU cannot be trusted",
                *mismatches
            ));
        }
        Ok(())
    };

    if sample {
        if let Some(first) = digests.first() {
            if *first != cpu_hash(first_nonce) {
                disagree(first_nonce)?;
            }
        }
    }

    for (index, gpu_hash) in digests.iter().enumerate() {
        if !crate::pow_compare::hash_meets_target(gpu_hash, target) {
            continue;
        }
        let nonce = first_nonce + index as u64;
        let cpu = cpu_hash(nonce);
        if crate::pow_compare::hash_meets_target(&cpu, target) {
            return Ok(Some((index, cpu)));
        }
        disagree(nonce)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::u256::U256;

    /// A stand-in CPU hash: never meets a small target.
    fn high(n: u64) -> [u8; 32] {
        let mut d = [0xFF; 32];
        d[24..].copy_from_slice(&n.to_be_bytes());
        d
    }

    const SMALL: U256 = U256::pow2(16);

    #[test]
    fn agreeing_batch_without_solution_passes_clean() {
        let digests: Vec<_> = (100..104).map(high).collect();
        let mut m = 0;
        assert_eq!(
            screen_batch(&digests, 100, true, SMALL, high, &mut m),
            Ok(None)
        );
        assert_eq!(m, 0);
    }

    #[test]
    fn solution_is_returned_with_the_cpu_digest() {
        let digests: Vec<_> = (7..10).map(high).collect();
        let mut m = 0;
        // Every digest meets the maximum target: the first nonce wins.
        assert_eq!(
            screen_batch(&digests, 7, false, U256::MAX, high, &mut m),
            Ok(Some((0, high(7))))
        );
        assert_eq!(m, 0);
    }

    #[test]
    fn cpu_valid_nonce_is_found_even_if_the_gpu_digest_was_wrong() {
        // The GPU reports an all-zero digest; the CPU's (different) digest is
        // still valid under the maximum target, so the block is found with the
        // CPU's digest.
        let digests = vec![[0u8; 32]];
        let mut m = 0;
        assert_eq!(
            screen_batch(&digests, 5, false, U256::MAX, high, &mut m),
            Ok(Some((0, high(5))))
        );
    }

    #[test]
    fn gpu_false_positives_are_counted_then_fatal() {
        // An all-zero GPU digest meets any target; the CPU says otherwise.
        let mut digests: Vec<_> = (0..4).map(high).collect();
        digests[2] = [0u8; 32];
        let mut m = 0;
        assert_eq!(
            screen_batch(&digests, 0, false, SMALL, high, &mut m),
            Ok(None)
        );
        assert_eq!(m, 1, "first false positive is tolerated");
        assert_eq!(
            screen_batch(&digests, 0, false, SMALL, high, &mut m),
            Ok(None)
        );
        assert_eq!(m, 2);
        let err = screen_batch(&digests, 0, false, SMALL, high, &mut m).unwrap_err();
        assert!(err.contains("3 times") && err.contains("nonce 2"), "{err}");
    }

    #[test]
    fn sampling_catches_a_silently_wrong_digest() {
        // Nothing meets the target, but the first digest is wrong.
        let mut digests: Vec<_> = (50..53).map(high).collect();
        digests[0][0] = 0xFE;
        let mut m = 0;
        assert_eq!(
            screen_batch(&digests, 50, false, SMALL, high, &mut m),
            Ok(None)
        );
        assert_eq!(m, 0, "an unsampled batch cannot see it");
        assert_eq!(
            screen_batch(&digests, 50, true, SMALL, high, &mut m),
            Ok(None)
        );
        assert_eq!(m, 1, "a sampled batch does");
    }
}
/// Mine an economic block template using CUDA.
///
/// GPU searches for a valid nonce. Existing Rust consensus code
/// independently verifies and assembles the resulting block.
/// This function does not submit blocks or modify chain state.
pub fn mine_template_gpu(
    template: &crate::block_template::BlockTemplate,
    start_nonce: u64,
    max_hashes: u64,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<crate::block_template::MinedBlock, String> {
    use crate::block_template::GrindOutcome;

    let mining = template.mining_template();

    match grind_gpu(&mining, start_nonce, max_hashes, stop)? {
        GrindOutcome::Found { nonce, .. } => template
            .assemble(nonce)
            .ok_or_else(|| "CPU consensus rejected GPU-mined nonce during assembly".to_string()),
        GrindOutcome::Exhausted { hashes } => {
            Err(format!("GPU nonce budget exhausted after {hashes} hashes"))
        }
        GrindOutcome::Interrupted { hashes } => {
            Err(format!("GPU mining interrupted after {hashes} hashes"))
        }
    }
}

#[cfg(cuda)]
unsafe extern "C" {
    fn vh_cuda_hash_economic_batch(
        network_magic: u32,
        header92: *const u8,
        nonce_start: u64,
        count: u32,
        scratchpad_bytes: u64,
        iterations: u32,
        out_digests: *mut u8,
    ) -> i32;
}

/// Hash consecutive canonical economic block nonces in one CUDA batch.
/// Returns digests in ascending nonce order.
pub fn hash_nonce_batch_gpu(
    network_magic: u32,
    serialized_header: &[u8; crate::header::HEADER_LEN],
    start_nonce: u64,
    count: u32,
    params: &crate::veltrishash::VeltrisHashParams,
) -> Result<Vec<[u8; 32]>, String> {
    if count == 0 || count > GPU_MAX_BATCH {
        return Err(format!(
            "GPU batch count must be between 1 and {GPU_MAX_BATCH}"
        ));
    }

    if start_nonce.checked_add(u64::from(count - 1)).is_none() {
        return Err("GPU batch nonce range overflows u64".to_string());
    }

    #[cfg(cuda)]
    {
        let scratchpad_bytes = u64::try_from(params.scratchpad_bytes)
            .map_err(|_| "scratchpad size exceeds u64".to_string())?;

        let mut digests = vec![[0u8; 32]; count as usize];

        let rc = unsafe {
            vh_cuda_hash_economic_batch(
                network_magic,
                serialized_header.as_ptr(),
                start_nonce,
                count,
                scratchpad_bytes,
                params.iterations,
                digests.as_mut_ptr().cast::<u8>(),
            )
        };

        if rc != 0 {
            return Err(format!("CUDA economic batch failed with code {rc}"));
        }

        Ok(digests)
    }

    #[cfg(not(cuda))]
    {
        let _ = (network_magic, serialized_header, start_nonce, params);
        Err("CUDA backend is not available in this build".to_string())
    }
}
