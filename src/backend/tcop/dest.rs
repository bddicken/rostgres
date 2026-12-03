/*-------------------------------------------------------------------------
 *
 * dest.rs
 *	  support for communication destinations
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/tcop/dest.rs
 *
 * Ported from dest.c.
 *
 * Port notes.
 *
 * The dummy receiver functions are stored in DestReceiver structs, so they
 * are private `unsafe extern "C" fn`s; nothing compares their addresses.
 * donothingCleanup is stored as both rShutdown and rDestroy, as in the C.
 * The four static const DestReceiver structs are immutable statics, so they
 * live in read-only memory as the C's do, and a write through None_Receiver
 * faults as it does in the C.  The C's `switch` statements on CommandDest
 * name every destination; the `match`es do too, and a value that is no
 * destination reaches pg_unreachable() in CreateDestReceiver, as in the C,
 * and does nothing in the other three, as the C's fall out of the switch.
 *
 *-------------------------------------------------------------------------
 */
/*
 *	 INTERFACE ROUTINES
 *		BeginCommand - initialize the destination at start of command
 *		CreateDestReceiver - create tuple receiver object for destination
 *		EndCommand - clean up the destination at end of command
 *		NullCommand - tell dest that an empty query string was recognized
 *		ReadyForQuery - tell dest that we are ready for a new query
 *
 *	 NOTES
 *		These routines do the appropriate work before and after
 *		tuples are returned by a query to keep the backend and the
 *		"destination" portals synchronized.
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(BeginCommand(_, _));
pg_check_decl!(CreateDestReceiver(_));
pg_check_decl!(EndCommandExtended(_, _, _, _));
pg_check_decl!(EndCommand(_, _, _));
pg_check_decl!(EndReplicationCommand(_));
pg_check_decl!(NullCommand(_));
pg_check_decl!(ReadyForQuery(_));

/* ----------------
 *		dummy DestReceiver functions
 * ----------------
 */
unsafe extern "C" fn donothingReceive(
    _slot: *mut TupleTableSlot,
    _self_: *mut DestReceiver,
) -> bool {
    true
}

unsafe extern "C" fn donothingStartup(
    _self_: *mut DestReceiver,
    _operation: c_int,
    _typeinfo: TupleDesc,
) {
}

unsafe extern "C" fn donothingCleanup(_self_: *mut DestReceiver) {
    /* this is used for both shutdown and destroy methods */
}

/* ----------------
 *		static DestReceiver structs for dest types needing no local state
 * ----------------
 */
static donothingDR: DestReceiver = DestReceiver {
    receiveSlot: Some(donothingReceive),
    rStartup: Some(donothingStartup),
    rShutdown: Some(donothingCleanup),
    rDestroy: Some(donothingCleanup),
    mydest: DestNone,
};

static debugtupDR: DestReceiver = DestReceiver {
    receiveSlot: Some(debugtup),
    rStartup: Some(debugStartup),
    rShutdown: Some(donothingCleanup),
    rDestroy: Some(donothingCleanup),
    mydest: DestDebug,
};

static printsimpleDR: DestReceiver = DestReceiver {
    receiveSlot: Some(printsimple),
    rStartup: Some(printsimple_startup),
    rShutdown: Some(donothingCleanup),
    rDestroy: Some(donothingCleanup),
    mydest: DestRemoteSimple,
};

static spi_printtupDR: DestReceiver = DestReceiver {
    receiveSlot: Some(spi_printtup),
    rStartup: Some(spi_dest_startup),
    rShutdown: Some(donothingCleanup),
    rDestroy: Some(donothingCleanup),
    mydest: DestSPI,
};

/*
 * Globally available receiver for DestNone.
 *
 * It's ok to cast the constness away as any modification of the none receiver
 * would be a bug (which gets easier to catch this way).
 */
#[unsafe(no_mangle)]
pub static mut None_Receiver: *mut DestReceiver = (&raw const donothingDR).cast_mut();

/* None_Receiver has the type tcop/dest.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut DestReceiver; 2] =
            [&raw mut pg_sys::None_Receiver, &raw mut None_Receiver];
    }
};

/* ----------------
 *		BeginCommand - initialize the destination at start of command
 * ----------------
 */
/* a function of its own in the C (dest.c): not inlined into postgres.rs
 * in this crate, for the stack depth under exec_simple_query (pg2b) */
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn BeginCommand(_commandTag: CommandTag, _dest: CommandDest) {
    /* Nothing to do at present */
}

/* ----------------
 *		CreateDestReceiver - return appropriate receiver function set for dest
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateDestReceiver(dest: CommandDest) -> *mut DestReceiver {
    /*
     * It's ok to cast the constness away as any modification of the none
     * receiver would be a bug (which gets easier to catch this way).
     */

    match dest {
        DestRemote | DestRemoteExecute => {
            return printtup_create_DR(dest);
        }

        DestRemoteSimple => {
            return (&raw const printsimpleDR).cast_mut();
        }

        DestNone => {
            return (&raw const donothingDR).cast_mut();
        }

        DestDebug => {
            return (&raw const debugtupDR).cast_mut();
        }

        DestSPI => {
            return (&raw const spi_printtupDR).cast_mut();
        }

        DestTuplestore => {
            return CreateTuplestoreDestReceiver();
        }

        DestIntoRel => {
            return CreateIntoRelDestReceiver(null_mut());
        }

        DestCopyOut => {
            return CreateCopyDestReceiver();
        }

        DestSQLFunction => {
            return CreateSQLFunctionDestReceiver();
        }

        DestTransientRel => {
            return CreateTransientRelDestReceiver(InvalidOid);
        }

        DestTupleQueue => {
            return CreateTupleQueueDestReceiver(null_mut());
        }

        DestExplainSerialize => {
            return CreateExplainSerializeDestReceiver(null_mut());
        }

        _ => {}
    }

    /* should never get here */
    pg_unreachable();
}

/* ----------------
 *		EndCommand - clean up the destination at end of command
 * ----------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn EndCommandExtended(
    qc: *const QueryCompletion,
    dest: CommandDest,
    force_undecorated_output: bool,
    noblock: bool,
) {
    let mut completionTag: [c_char; COMPLETION_TAG_BUFSIZE as usize] =
        [0; COMPLETION_TAG_BUFSIZE as usize]; /* uninitialized in the C */
    let len: Size;

    match dest {
        DestRemote | DestRemoteExecute | DestRemoteSimple => {
            len = BuildQueryCompletionString(
                completionTag.as_mut_ptr(),
                qc,
                force_undecorated_output,
            );
            /* len < COMPLETION_TAG_BUFSIZE: BuildQueryCompletionString's contract */
            if noblock {
                pq_putmessage_noblock(
                    PqMsg_CommandComplete as c_char,
                    completionTag.as_ptr(),
                    len + 1,
                );
            } else {
                pq_putmessage(
                    PqMsg_CommandComplete as c_char,
                    completionTag.as_ptr(),
                    len + 1,
                );
            }
        }

        DestNone | DestDebug | DestSPI | DestTuplestore | DestIntoRel | DestCopyOut
        | DestSQLFunction | DestTransientRel | DestTupleQueue | DestExplainSerialize => {}

        _ => {}
    }
}

/* a function of its own in the C (dest.c): not inlined into postgres.rs
 * in this crate, for the stack depth under exec_simple_query (pg2b) */
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn EndCommand(
    qc: *const QueryCompletion,
    dest: CommandDest,
    force_undecorated_output: bool,
) {
    EndCommandExtended(qc, dest, force_undecorated_output, false);
}

/* ----------------
 *		EndReplicationCommand - stripped down version of EndCommand
 *
 *		For use by replication commands.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EndReplicationCommand(commandTag: *const c_char) {
    /* strlen() of a string in memory is below SIZE_MAX */
    pq_putmessage(
        PqMsg_CommandComplete as c_char,
        commandTag,
        strlen(commandTag) + 1,
    );
}

/* ----------------
 *		NullCommand - tell dest that an empty query string was recognized
 *
 *		This ensures that there will be a recognizable end to the response
 *		to an Execute message in the extended query protocol.
 * ----------------
 */
/* a function of its own in the C (dest.c): not inlined into postgres.rs
 * in this crate, for the stack depth under exec_simple_query (pg2b) */
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn NullCommand(dest: CommandDest) {
    match dest {
        DestRemote | DestRemoteExecute | DestRemoteSimple => {
            /* Tell the FE that we saw an empty query string */
            pq_putemptymessage(PqMsg_EmptyQueryResponse as c_char);
        }

        DestNone | DestDebug | DestSPI | DestTuplestore | DestIntoRel | DestCopyOut
        | DestSQLFunction | DestTransientRel | DestTupleQueue | DestExplainSerialize => {}

        _ => {}
    }
}

/* ----------------
 *		ReadyForQuery - tell dest that we are ready for a new query
 *
 *		The ReadyForQuery message is sent so that the FE can tell when
 *		we are done processing a query string.
 *		In versions 3.0 and up, it also carries a transaction state indicator.
 *
 *		Note that by flushing the stdio buffer here, we can avoid doing it
 *		most other places and thus reduce the number of separate packets sent.
 * ----------------
 */
/* a function of its own in the C (dest.c): not inlined into postgres.rs
 * in this crate, for the stack depth under exec_simple_query (pg2b) */
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn ReadyForQuery(dest: CommandDest) {
    match dest {
        DestRemote | DestRemoteExecute | DestRemoteSimple => {
            {
                let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

                pq_beginmessage(buf.as_mut_ptr(), PqMsg_ReadyForQuery as c_char);
                pq_sendbyte(buf.as_mut_ptr(), TransactionBlockStatusCode() as uint8);
                pq_endmessage(buf.as_mut_ptr());
            }
            /* Flush output at end of cycle in any case. */
            pq_flush();
        }

        DestNone | DestDebug | DestSPI | DestTuplestore | DestIntoRel | DestCopyOut
        | DestSQLFunction | DestTransientRel | DestTupleQueue | DestExplainSerialize => {}

        _ => {}
    }
}
