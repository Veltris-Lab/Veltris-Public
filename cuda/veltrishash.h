/* VeltrisHash CUDA backend — C ABI shared with the Rust `gpu-miner` binary.
 *
 * This header is the contract between `src/gpu_miner.rs` (FFI, behind
 * `cfg(cuda)`) and `cuda/veltrishash.cu`. It is compiled only where the CUDA
 * toolkit is present; without it, gpu-miner uses its CPU fallback and none of
 * this is referenced. Nothing here touches consensus: the kernel recomputes the
 * exact VeltrisHash defined in `src/veltrishash.rs`, and the CPU always
 * re-verifies any GPU-found solution before it is submitted.
 */
#ifndef VELTRISHASH_CUDA_H
#define VELTRISHASH_CUDA_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Status codes returned by every entry point. */
#define VH_OK 0
#define VH_ERR_NO_DEVICE -1  /* no CUDA device / init failed          */
#define VH_ERR_OOM -2        /* scratchpad allocation failed          */
#define VH_ERR_DEVICE_LOST -3/* device reset / lost mid-launch (TDR)  */
#define VH_ERR_LAUNCH -4     /* kernel launch or sync error           */
#define VH_ERR_ARGS -5       /* invalid arguments                     */

/* One VeltrisHash job: the committed header fields (already reduced to the two
 * 32-byte commitments the hash consumes) plus the memory-hard parameters. This
 * mirrors `veltris::veltrishash::VeltrisHashInput` + `VeltrisHashParams`, with
 * the nonce supplied separately so a search can vary it. */
typedef struct VhJob {
    uint32_t network_magic;
    uint64_t height;
    uint8_t  prev_commit[32];
    uint8_t  merkle_commit[32];
    uint64_t timestamp;
    uint64_t scratchpad_bytes; /* 8 KiB (devnet) .. 32 MiB */
    uint32_t iterations;
} VhJob;

/* Device description filled by vh_cuda_device_info. temperature_c is -1 when
 * unavailable from the runtime (the Rust side then tries nvidia-smi). */
typedef struct VhDeviceInfo {
    char     name[256];
    uint64_t total_mem;
    uint64_t free_mem;
    int      temperature_c;
    int      major;
    int      minor;
} VhDeviceInfo;

/* Number of CUDA devices, or a negative VH_ERR_* on failure. */
int vh_cuda_device_count(void);

/* Fill *out for device `index`. Returns VH_OK or a negative VH_ERR_*. */
int vh_cuda_device_info(int index, VhDeviceInfo *out);

/* Select and initialize device `index`. Returns VH_OK or a negative VH_ERR_*. */
int vh_cuda_init(int index);

/* Compute the VeltrisHash digest for (job, nonce) on the GPU and write 32 bytes
 * to out_digest. Used by the frozen-vector / equivalence tests. Returns VH_OK
 * or a negative VH_ERR_*. */
int vh_cuda_hash_one(const VhJob *job, uint64_t nonce, uint8_t out_digest[32]);

/* Compute VeltrisHash from an externally supplied canonical 32-byte seed.
 * Used by the economic blockchain hashing path. Returns VH_OK or VH_ERR_*.
 * The caller must validate the seed and parameters against consensus. */
int vh_cuda_hash_seed(const uint8_t seed[32], uint64_t scratchpad_bytes,
                      uint32_t iterations, uint8_t out_digest[32]);

/* Hash a batch of consecutive economic block-header nonces.
 * header92 is the canonical serialized header; bytes 84..91 are replaced
 * with each candidate nonce in little-endian order.
 * out_digests receives count consecutive 32-byte VeltrisHash digests.
 * The Rust caller performs full U256 target validation and CPU verification.
 * Keep count small to respect GPU memory and Windows TDR limits.
 * Returns VH_OK or a negative VH_ERR_* code.
 */
int vh_cuda_hash_economic_batch(
    uint32_t network_magic,
    const uint8_t header92[92],
    uint64_t nonce_start,
    uint32_t count,
    uint64_t scratchpad_bytes,
    uint32_t iterations,
    uint8_t *out_digests);
/* Reusable economic GPU context.
 * Opaque handle; implementation owns device allocations.
 * Must be destroyed before resetting its CUDA device.
 * Context operations and device shutdown require synchronization.
 */
typedef struct VhEconomicContext VhEconomicContext;

int vh_cuda_economic_context_create(
    uint32_t max_count,
    uint64_t scratchpad_bytes,
    VhEconomicContext **out_context);

int vh_cuda_economic_context_hash(
    VhEconomicContext *context,
    uint32_t network_magic,
    const uint8_t header92[92],
    uint64_t nonce_start,
    uint32_t count,
    uint32_t iterations,
    uint8_t *out_digests);

void vh_cuda_economic_context_destroy(
    VhEconomicContext *context);
/* Search nonces [nonce_start, nonce_start+count) using `contexts` private
 * scratchpads, looking for a digest whose hex has at least `target_zeros`
 * leading zero digits. On a hit, sets *out_nonce and writes the 32-byte digest
 * to out_digest and returns 1. Returns 0 if none found. *out_hashes receives
 * the number of nonces evaluated. Negative return = VH_ERR_*. Keep `count`
 * small (batched by the caller) so each launch stays under the Windows TDR
 * watchdog. */
int vh_cuda_search(const VhJob *job, uint64_t nonce_start, uint64_t count,
                   uint32_t contexts, uint32_t target_zeros, uint64_t *out_nonce,
                   uint8_t out_digest[32], uint64_t *out_hashes);

/* Release device buffers/context. Safe to call when uninitialized. */
void vh_cuda_shutdown(void);

/* CUDA runtime version (e.g. 13030 for 13.3), or 0 on error. */
int vh_cuda_runtime_version(void);

#ifdef __cplusplus
}
#endif

#endif /* VELTRISHASH_CUDA_H */
