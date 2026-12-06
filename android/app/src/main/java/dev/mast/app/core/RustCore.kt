package dev.mast.app.core

import uniffi.mast_ffi.RuleException

/**
 * The Rust core, through the bindings that scripts/android-build-core.sh
 * generates from crates/mast-ffi. Loading it loads libmast_ffi.so.
 */
object RustCore {
    /** The rule model version the core understands. */
    val modelVersion: Int by lazy { uniffi.mast_ffi.modelVersion().toInt() }

    /**
     * Checks a rule (the data of a `core/rule` event) and returns it in normal
     * form, or the core's reason for rejecting it.
     */
    fun validateRule(json: String): Result<String> =
        try {
            Result.success(uniffi.mast_ffi.validateRule(json))
        } catch (error: RuleException) {
            Result.failure(IllegalArgumentException(error.message, error))
        }
}
