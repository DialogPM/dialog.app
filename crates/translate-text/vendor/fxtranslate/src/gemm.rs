//! Accelerated int8 GEMM for the shifted int8 affine (`int8shiftAlphaAll`).
//!
//! [`PreparedB`] holds a weight transformed once into a register-blocked int8
//! layout; [`PreparedB::matmul`] then runs the SIMD GEMM. It computes the same
//! result as [`crate::ops::intgemm_affine`] — the scalar kernel validated against
//! the marian oracle — so `tests/gemm_parity.rs` pins this path to that scalar
//! reference (and thus, transitively, to the oracle).
//!
//! Two implementations behind one surface (`PreparedB::{new, matmul, read_row}` + `backend`):
//! 1. **`gemmology_simd`**: the vendored gemmology kernels via FFI (`src/gemmology_shim.cpp`),
//!    compiled for several instruction sets by `build.rs`. The one used is the best this
//!    processor has, found out at run time.
//! 2. **scalar stub**, where there is no kernel: [`PreparedB::new`] always returns `None`, so
//!    callers use [`crate::ops::intgemm_affine`]. The same happens on an x86_64 processor that
//!    has neither AVX2 nor SSSE3.

#[cfg(gemmology_simd)]
mod imp {
    use std::os::raw::{c_char, c_void};

    /// The functions of one compiled kernel.
    struct Kernel {
        prepare_b: unsafe extern "C" fn(*const i8, usize, usize) -> *mut c_void,
        free_b: unsafe extern "C" fn(*mut c_void),
        multiply: unsafe extern "C" fn(*mut c_void, *const u8, usize, f32, *const f32, *mut f32),
        prepared_bytes: unsafe extern "C" fn() -> usize,
        read_row: unsafe extern "C" fn(*const c_void, usize, *mut i8),
        backend_name: unsafe extern "C" fn() -> *const c_char,
    }

    macro_rules! kernel {
        ($name:ident, $suffix:literal) => {
            static $name: Kernel = {
                extern "C" {
                    #[link_name = concat!("gemmology_prepare_b_", $suffix)]
                    fn prepare_b(b_transposed: *const i8, n: usize, k: usize) -> *mut c_void;
                    #[link_name = concat!("gemmology_free_b_", $suffix)]
                    fn free_b(handle: *mut c_void);
                    #[link_name = concat!("gemmology_multiply_", $suffix)]
                    fn multiply(handle: *mut c_void, a: *const u8, m: usize, unquant: f32, bias: *const f32, out: *mut f32);
                    #[link_name = concat!("gemmology_prepared_bytes_", $suffix)]
                    fn prepared_bytes() -> usize;
                    #[link_name = concat!("gemmology_read_row_", $suffix)]
                    fn read_row(handle: *const c_void, id: usize, out: *mut i8);
                    #[link_name = concat!("gemmology_backend_name_", $suffix)]
                    fn backend_name() -> *const c_char;
                }
                Kernel { prepare_b, free_b, multiply, prepared_bytes, read_row, backend_name }
            };
        };
    }

    #[cfg(target_arch = "aarch64")]
    kernel!(I8MM, "i8mm");
    #[cfg(target_arch = "aarch64")]
    kernel!(NEON, "neon");
    #[cfg(target_arch = "x86_64")]
    kernel!(AVX2, "avx2");
    #[cfg(target_arch = "x86_64")]
    kernel!(SSSE3, "ssse3");

    /// The kernel of this processor, the same for as long as the program runs; None: the scalar
    /// one. `FXTRANSLATE_KERNEL` set to "baseline" or "scalar" passes over the better ones, to
    /// test on one computer what others do.
    fn kernel() -> Option<&'static Kernel> {
        static CHOSEN: std::sync::OnceLock<Option<&'static Kernel>> = std::sync::OnceLock::new();
        *CHOSEN.get_or_init(|| {
            let asked = std::env::var("FXTRANSLATE_KERNEL").unwrap_or_default();
            if asked == "scalar" {
                return None;
            }
            let best = asked != "baseline";
            #[cfg(target_arch = "aarch64")]
            return Some(if best && std::arch::is_aarch64_feature_detected!("i8mm") { &I8MM } else { &NEON });
            #[cfg(target_arch = "x86_64")]
            return if best && std::arch::is_x86_feature_detected!("avx2") {
                Some(&AVX2)
            } else if std::arch::is_x86_feature_detected!("ssse3") {
                Some(&SSSE3)
            } else {
                None
            };
        })
    }

    /// Total retained bytes of prepared-B weight buffers — the persistent C++
    /// allocations gemmology holds, which dhat (Rust-heap only) cannot see. For
    /// memory accounting.
    pub fn prepared_bytes() -> usize {
        // SAFETY: reads an atomic counter in the shim; always valid.
        kernel().map_or(0, |k| unsafe { (k.prepared_bytes)() })
    }

    /// The xsimd arch the SIMD kernel was compiled for ("i8mm+neon64", "avx2", …),
    /// read from the compiled shim itself. Lets callers and CI prove which kernel
    /// is live rather than trusting it didn't silently fall back to scalar — the
    /// scalar stub below reports "scalar" instead.
    pub fn backend() -> &'static str {
        let Some(k) = kernel() else { return "scalar" };
        // SAFETY: the shim returns a pointer to a static, NUL-terminated string
        // (xsimd's `Arch::name()`), valid for the whole program.
        let name = unsafe { std::ffi::CStr::from_ptr((k.backend_name)()) };
        name.to_str().unwrap_or("unknown")
    }

    /// A weight matrix prepared once into gemmology's register-blocked int8 layout.
    ///
    /// Logically a transposed weight `[n, k]` (row-major, `w[col * k + kk]`) — the
    /// same orientation [`crate::ops::intgemm_affine`] consumes. Owns aligned
    /// native memory freed on drop. Holds a raw pointer, so it is neither `Send`
    /// nor `Sync` (used single-threaded behind the engine's `&self`).
    pub struct PreparedB {
        kernel: &'static Kernel,
        handle: *mut c_void,
        n: usize,
        k: usize,
    }

    impl PreparedB {
        /// Prepare a logical transposed int8 weight `[n, k]`. Returns `None` if
        /// `k` is not a multiple of the int8 SIMD register width (16 on i8mm/NEON,
        /// 32 on AVX2, 64 on AVX-512), in which case the caller uses the scalar
        /// kernel.
        ///
        /// # Panics
        /// If `b_transposed.len() != n * k`.
        pub fn new(b_transposed: &[i8], n: usize, k: usize) -> Option<PreparedB> {
            assert_eq!(b_transposed.len(), n * k, "B length must be n * k");
            let kernel = kernel()?;
            // SAFETY: pointer/len are consistent with (n, k); the shim only reads
            // n*k bytes and copies them into its own buffer.
            let handle = unsafe { (kernel.prepare_b)(b_transposed.as_ptr(), n, k) };
            if handle.is_null() {
                None
            } else {
                Some(PreparedB { kernel, handle, n, k })
            }
        }

        /// `out[m, n] = unquant * (A[m,k] · W[k,n]) + bias[n]`, where `a` is the
        /// shifted uint8 activation `[m, k]` (row-major) and `bias` is the prepared
        /// bias of length `n`. Returns `[m, n]` row-major.
        ///
        /// # Panics
        /// If `a.len() != m * k` or `bias.len() != n`.
        pub fn matmul(&self, a: &[u8], m: usize, unquant: f32, bias: &[f32]) -> Vec<f32> {
            let mut out = Vec::new();
            self.matmul_into(a, m, unquant, bias, &mut out);
            out
        }

        /// [`matmul`] into a caller-owned buffer (resized to `[m, n]`), reused
        /// across calls to avoid a fresh allocation per GEMM. The shim's own
        /// A/bias/output scratch is likewise persistent, so a steady-state call
        /// allocates nothing.
        ///
        /// # Panics
        /// If `a.len() != m * k` or `bias.len() != n`.
        pub fn matmul_into(
            &self,
            a: &[u8],
            m: usize,
            unquant: f32,
            bias: &[f32],
            out: &mut Vec<f32>,
        ) {
            assert_eq!(a.len(), m * self.k, "A length must be m * k");
            assert_eq!(bias.len(), self.n, "bias length must be n");
            out.clear();
            out.resize(m * self.n, 0.0);
            // SAFETY: buffers match the shim's expected dimensions; `out` is sized
            // m*n and fully written. The shim mutates only its own C++ scratch.
            unsafe {
                (self.kernel.multiply)(
                    self.handle,
                    a.as_ptr(),
                    m,
                    unquant,
                    bias.as_ptr(),
                    out.as_mut_ptr(),
                );
            }
        }

        /// Read logical row `id` of the prepared weight back into `out` (length
        /// `k`), reversing the register-blocked pack. This lets a caller drop the
        /// raw int8 copy and serve row lookups (e.g. embeddings) out of this one
        /// packed buffer.
        ///
        /// # Panics
        /// If `out.len() != k` or `id >= n`.
        pub fn read_row(&self, id: usize, out: &mut [i8]) {
            assert_eq!(out.len(), self.k, "out length must be k");
            assert!(id < self.n, "row id {id} out of range (n = {})", self.n);
            // SAFETY: id < n and out has length k; the shim writes exactly k bytes
            // into out and only reads its own packed buffer.
            unsafe { (self.kernel.read_row)(self.handle, id, out.as_mut_ptr()) };
        }
    }

    impl Drop for PreparedB {
        fn drop(&mut self) {
            // SAFETY: `handle` came from gemmology_prepare_b and is freed exactly once.
            unsafe { (self.kernel.free_b)(self.handle) };
        }
    }

    // SAFETY: the packed weight buffer behind `handle` is written once by
    // `gemmology_prepare_b` and is thereafter read-only — `matmul`/`read_row` only
    // read it, and the shim allocates its A/bias/output scratch per call (see
    // `gemmology_shim.cpp`), so it holds no shared mutable state. Concurrent calls
    // on the same `&PreparedB` from multiple threads therefore only perform
    // disjoint reads, which is sound. This lets an `Engine` be shared across worker
    // threads (feature `threads`) without duplicating the packed weights. Not
    // `Send`: ownership/drop should stay on the thread that created it.
    unsafe impl Sync for PreparedB {}
}

/// Scalar-fallback stub: no accelerated kernel is live for this target (no wired
/// gemmology arch, i.e. not aarch64 or x86_64). [`PreparedB::new`] always returns `None`, so
/// every caller keeps the scalar [`crate::ops::intgemm_affine`] path; the compute methods exist
/// only to satisfy those call sites and are never reached.
#[cfg(not(gemmology_simd))]
mod imp {
    /// Always 0 — no SIMD weights are prepared without a kernel.
    pub fn prepared_bytes() -> usize {
        0
    }

    /// "scalar" — no SIMD kernel was compiled, so every GEMM uses
    /// [`crate::ops::intgemm_affine`]. A caller/CI check that requires a real SIMD
    /// backend asserts against this value (see tests/gemm_parity.rs).
    pub fn backend() -> &'static str {
        "scalar"
    }

    /// Stub mirror of the SIMD [`PreparedB`]; never constructed.
    pub struct PreparedB {
        _never: (),
    }

    impl PreparedB {
        /// Always `None` on a scalar build — the caller uses the scalar kernel.
        pub fn new(b_transposed: &[i8], n: usize, k: usize) -> Option<PreparedB> {
            debug_assert_eq!(b_transposed.len(), n * k, "B length must be n * k");
            None
        }

        pub fn matmul(&self, _a: &[u8], _m: usize, _unquant: f32, _bias: &[f32]) -> Vec<f32> {
            unreachable!("scalar-fallback PreparedB is never constructed")
        }

        pub fn matmul_into(
            &self,
            _a: &[u8],
            _m: usize,
            _unquant: f32,
            _bias: &[f32],
            _out: &mut Vec<f32>,
        ) {
            unreachable!("scalar-fallback PreparedB is never constructed")
        }

        pub fn read_row(&self, _id: usize, _out: &mut [i8]) {
            unreachable!("scalar-fallback PreparedB is never constructed")
        }
    }
}

pub use imp::{backend, prepared_bytes, PreparedB};
