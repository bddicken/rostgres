//! Twins of the inline functions in src/include/access/valid.h.

use core::ffi::*;

use crate::*;

/* added by e43 */

/// HeapKeyTest
///
///      Test a heap tuple to see if it satisfies a scan key.
///
/// ```c
/// static inline bool
/// HeapKeyTest(HeapTuple tuple, TupleDesc tupdesc, int nkeys, ScanKey keys)
/// {
///     int         cur_nkeys = nkeys;
///     ScanKey     cur_key = keys;
///
///     for (; cur_nkeys--; cur_key++)
///     {
///         Datum       atp;
///         bool        isnull;
///         Datum       test;
///
///         if (cur_key->sk_flags & SK_ISNULL)
///             return false;
///
///         atp = heap_getattr(tuple, cur_key->sk_attno, tupdesc, &isnull);
///
///         if (isnull)
///             return false;
///
///         test = FunctionCall2Coll(&cur_key->sk_func,
///                                  cur_key->sk_collation,
///                                  atp, cur_key->sk_argument);
///
///         if (!DatumGetBool(test))
///             return false;
///     }
///
///     return true;
/// }
/// ```
///
/// The loop runs while `cur_nkeys--` is not zero: the test reads the value
/// before the decrement, which wraps as in the C (`-fwrapv`).
#[inline(always)]
pub unsafe fn HeapKeyTest(
    tuple: HeapTuple,
    tupdesc: TupleDesc,
    nkeys: c_int,
    keys: ScanKey,
) -> bool {
    let mut cur_nkeys: c_int = nkeys;
    let mut cur_key: ScanKey = keys;

    loop {
        /* cur_nkeys-- */
        let before: c_int = cur_nkeys;
        cur_nkeys = cur_nkeys.wrapping_sub(1);
        if before == 0 {
            break;
        }

        let atp: Datum;
        let mut isnull: bool = false;
        let test: Datum;

        if ((*cur_key).sk_flags & SK_ISNULL) != 0 {
            return false;
        }

        atp = heap_getattr(
            tuple,
            (*cur_key).sk_attno as c_int,
            tupdesc,
            &raw mut isnull,
        );

        if isnull {
            return false;
        }

        test = FunctionCall2Coll(
            &raw mut (*cur_key).sk_func,
            (*cur_key).sk_collation,
            atp,
            (*cur_key).sk_argument,
        );

        if !DatumGetBool(test) {
            return false;
        }

        /* cur_key++ */
        cur_key = cur_key.wrapping_add(1);
    }

    true
}
