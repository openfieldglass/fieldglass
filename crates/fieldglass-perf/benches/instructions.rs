//! Instruction counts per scenario, under Callgrind (the gated work tier).
//!
//!     FIELDGLASS_PERF_CORPUS=<dir> FIELDGLASS_PERF_FIXED_SEED=<fixed_seed.so> \
//!         cargo bench --bench instructions -- --save-summary=json
//!
//! Needs Valgrind and a `gungraun-runner` of the same version as the `gungraun`
//! dev-dependency; `run.sh` checks both before it starts and fails when either
//! is missing, rather than letting the tier skip. `run.sh` also builds
//! `fixed_seed.c` and names it in `FIELDGLASS_PERF_FIXED_SEED` ([`config`]).
//!
//! Every scenario in the catalog is one benchmark. Gungraun runs `prepare` as
//! setup, outside the instrumented function, and the benchmark hands the
//! prepared scenario back so its output is dropped outside it too: the count is
//! the operation's and nothing else's. The corpus and the catalog are read on
//! another thread ([`isolated`]), so the heap the operation starts from does
//! not depend on how many inputs the corpus holds. `prepare` ends by settling
//! glibc's heap ([`settle_heap`]), so the allocator work preparation leaves
//! behind is done before the count starts rather than inside it. And the hash
//! seed is fixed ([`assert_fixed_seed`]), so the heap it starts from is the
//! same on every run.

use std::hint::black_box;

use fieldglass_perf::{Corpus, Prepared, Via, isolated};
use gungraun::Callgrind;
use gungraun::prelude::*;

/// Scenario ids in catalog order. Gungraun names each benchmark by its
/// position, so `tools/check_perf_gate.py` maps positions back through this
/// same list, which `run.sh` writes out with `--list`.
///
/// Gungraun builds this list in the measured process too. It is read on
/// another thread and leaked ([`isolated::scenario_ids`]), so a list that grows
/// with the corpus leaves nothing in the heap the operation runs on, and
/// nothing is freed when Gungraun drops what is left of it.
fn scenario_ids() -> &'static [&'static str] {
    isolated::scenario_ids(corpus)
}

fn corpus() -> Corpus {
    Corpus::from_env().expect("the corpus named by FIELDGLASS_PERF_CORPUS")
}

fn prepare(id: &&'static str) -> Prepared {
    // The corpus and the catalog live on another thread's heap, so this
    // scenario's preparation starts from the same heap however many inputs the
    // corpus holds (#1774).
    // The check runs first on that thread, a fresh one, so it reads the
    // thread's own seed before anything else there has drawn on it.
    let open = || {
        assert_fixed_seed();
        corpus()
    };
    let (corpus, scenario) = isolated::scenario(open, id);
    let prepared = Prepared::new(corpus, scenario, Via::Memory);
    // Last: nothing is freed between here and the operation.
    settle_heap();
    prepared
}

/// Start the operation from the same allocator state, whatever preparation
/// allocated and freed.
///
/// glibc keeps small freed chunks in fastbins and merges them into its free
/// lists only when something forces it (`malloc_consolidate`): a request above
/// the small-bin range, or a large free. Left alone, the first such call inside
/// the operation pays to merge what preparation freed, tens of thousands of
/// instructions that follow preparation's allocations rather than the
/// operation's. On PR #1799, adding one unused field moved
/// `zarr-v3-zstd-S/open` and `netcdf-classic-S/slice` by 40 to 55 thousand;
/// on #1818, lengthening the corpus path moved `grib2-5.41-L/codec` by 157
/// thousand.
/// `malloc_trim(0)` consolidates every arena and hands free pages back to the
/// system, so the only fastbin chunks the operation meets are its own.
///
/// It does not make the heap identical. Where preparation's free chunks sit
/// still decides which requests the free lists serve and which grow the heap,
/// and the per-thread cache keeps what preparation left in it. Measured on
/// #1818, that leaves a row moving by under a quarter of its gate tolerance,
/// where the merging alone used to take more than twice it.
///
/// Two ways without `unsafe` were measured the same way and are noisier, by
/// the largest residual in estimated cycles: turning fastbins off with
/// `GLIBC_TUNABLES=glibc.malloc.mxfast=0` left 44% of tolerance, and forcing
/// the merge by allocating and freeing one 96 KiB block left 60%, against 22%
/// for the trim. So this is the one `unsafe` call, kept in this function.
fn settle_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            /// glibc's `<malloc.h>`. Returns 1 when memory went back to the
            /// system and 0 when none could; neither is an error.
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim` takes a byte count, not a pointer, and works on
        // the allocator's own free lists under the allocator's lock. It moves
        // and frees no live allocation. glibc has no safe binding for it, and
        // the safe alternatives above measured noisier.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        unsafe {
            malloc_trim(0);
        }
    }
}

/// `RandomState::new().hash_one(0u64)` as the first hasher on a thread, when
/// `fixed_seed.c` supplies the seed, under the Rust release pinned in
/// `rust-toolchain.toml`.
const FIXED_SEED_HASH: u64 = 0xd3da_b83d_e79b_50f0;

/// Panic unless the hash seed is the one `fixed_seed.c` supplies.
///
/// std seeds the `RandomState` behind every `HashMap` from `getrandom`, once
/// per thread, and that seed changes the heap layout the operation starts
/// from. On #2634 it moved `netcdf4-zlib-S/slice` by 0.43% in estimated cycles
/// in 4 runs of 18, and every row wandered a little from run to run. std looks
/// `getrandom` up as a weak libc symbol so a preloaded one wins, which is what
/// [`config`] arranges. If std ever makes the syscall itself, or the preload
/// is missing, the seed is random again and nothing else would say so; this
/// check makes that a failure. Must be the first `RandomState::new` on a fresh
/// thread: each later one on the same thread adds one to the key.
///
/// A new Rust release can change the hasher and so this value, with the seed
/// still fixed. Then confirm two runs agree and record the new value.
fn assert_fixed_seed() {
    use std::hash::{BuildHasher, RandomState};

    let hash = RandomState::new().hash_one(0u64);
    assert!(
        hash == FIXED_SEED_HASH,
        "the hash seed is not fixed: hash_one(0) is {hash:#018x}, expected \
         {FIXED_SEED_HASH:#018x}. Callgrind counts wander with a random seed (#2634). \
         Run the bench through crates/fieldglass-perf/run.sh, which preloads \
         benches/fixed_seed.c; after a toolchain bump, record the new value"
    );
}

#[library_benchmark]
#[benches::scenario(iter = scenario_ids(), setup = prepare)]
fn run(mut prepared: Prepared) -> Prepared {
    black_box(prepared.execute());
    prepared
}

library_benchmark_group!(name = scenarios, benchmarks = [run]);

/// Cache geometry fixed rather than read from the host CPU. Callgrind's cache
/// simulation otherwise takes the machine's own cache sizes, so the estimated
/// cycles — which weigh misses — would differ between a laptop and a runner
/// running the same instructions. These are a common desktop shape: 32 KiB
/// 8-way L1 and 8 MiB 16-way last-level, 64-byte lines.
const CACHE: [&str; 3] = ["--I1=32768,8,64", "--D1=32768,8,64", "--LL=8388608,16,64"];

/// The measured command gets the corpus and `fixed_seed.c` preloaded.
///
/// Gungraun clears the environment of the process it measures, so the preload
/// is set there by name rather than passed through. Gungraun sets it on the
/// command it spawns, so `setarch`, the Valgrind wrapper and the measured
/// process load it; cargo, the bench binary and the runner keep the system's
/// `getrandom`.
fn config() -> LibraryBenchmarkConfig {
    let fixed_seed = std::env::var_os("FIELDGLASS_PERF_FIXED_SEED").expect(
        "FIELDGLASS_PERF_FIXED_SEED names the built benches/fixed_seed.c; \
         run the bench through crates/fieldglass-perf/run.sh",
    );
    let mut config = LibraryBenchmarkConfig::default();
    config
        .pass_through_envs(["FIELDGLASS_PERF_CORPUS"])
        .env("LD_PRELOAD", fixed_seed)
        .tool(Callgrind::with_args(CACHE));
    config
}

main!(
    config = config();
    library_benchmark_groups = scenarios
);
