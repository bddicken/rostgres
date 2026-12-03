/*-------------------------------------------------------------------------
 *
 * sinval.rs
 *	  POSTGRES shared cache invalidation communication code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/sinval.rs
 *
 * Ported from sinval.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * catchupInterruptPending is volatile sig_atomic_t in the C, because a
 * signal handler sets it, and ReceiveSharedInvalidMessages()'s nextmsg and
 * nummsgs are static volatile ints: every access to the three is a
 * read_volatile or a write_volatile.
 *
 * ReceiveSharedInvalidMessages()'s static locals are file-level statics
 * here, with the same names; messages[] is addressed through messages_at(),
 * without a bounds check, as the C indexes it.
 */

use core::ffi::*;
use core::ptr::{read_volatile, write_volatile};

use pg_sys::*;

pg_check_decl!(SendSharedInvalidMessages(_, _));
pg_check_decl!(ReceiveSharedInvalidMessages(_, _));
pg_check_decl!(HandleCatchupInterrupt());
pg_check_decl!(ProcessCatchupInterrupt());

/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut SharedInvalidMessageCounter: uint64 = 0;

/*
 * Because backends sitting idle will not be reading sinval events, we
 * need a way to give an idle backend a swift kick in the rear and make
 * it catch up before the sinval queue overflows and forces it to go
 * through a cache reset exercise.  This is done by sending
 * PROCSIG_CATCHUP_INTERRUPT to any backend that gets too far behind.
 *
 * The signal handler will set an interrupt pending flag and will set the
 * processes latch. Whenever starting to read from the client, or when
 * interrupted while doing so, ProcessClientReadInterrupt() will call
 * ProcessCatchupEvent().
 */
#[unsafe(no_mangle)]
pub static mut catchupInterruptPending: sig_atomic_t = false as sig_atomic_t;

/* the two variables have the types storage/sinval.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut uint64; 2] = [
            &raw mut pg_sys::SharedInvalidMessageCounter,
            &raw mut SharedInvalidMessageCounter,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::catchupInterruptPending,
            &raw mut catchupInterruptPending,
        ];
    }
};

/*
 * SendSharedInvalidMessages
 *	Add shared-cache-invalidation message(s) to the global SI message queue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendSharedInvalidMessages(
    msgs: *const SharedInvalidationMessage,
    n: c_int,
) {
    SIInsertDataEntries(msgs, n);
}

/* #define MAXINVALMSGS 32 (inside ReceiveSharedInvalidMessages) */
const MAXINVALMSGS: c_int = 32;

/* ReceiveSharedInvalidMessages()'s static locals */
static mut messages: [SharedInvalidationMessage; MAXINVALMSGS as usize] =
    unsafe { core::mem::zeroed::<[SharedInvalidationMessage; MAXINVALMSGS as usize]>() };

/*
 * We use volatile here to prevent bugs if a compiler doesn't realize that
 * recursion is a possibility ...
 */
static mut nextmsg: c_int = 0;
static mut nummsgs: c_int = 0;

/* &messages[i], as the C indexes */
#[inline(always)]
unsafe fn messages_at(i: c_int) -> *mut SharedInvalidationMessage {
    (&raw mut messages)
        .cast::<SharedInvalidationMessage>()
        .wrapping_offset(i as isize)
}

/*
 * ReceiveSharedInvalidMessages
 *		Process shared-cache-invalidation messages waiting for this backend
 *
 * We guarantee to process all messages that had been queued before the
 * routine was entered.  It is of course possible for more messages to get
 * queued right after our last SIGetDataEntries call.
 *
 * NOTE: it is entirely possible for this routine to be invoked recursively
 * as a consequence of processing inside the invalFunction or resetFunction.
 * Furthermore, such a recursive call must guarantee that all outstanding
 * inval messages have been processed before it exits.  This is the reason
 * for the strange-looking choice to use a statically allocated buffer array
 * and counters; it's so that a recursive call can process messages already
 * sucked out of sinvaladt.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReceiveSharedInvalidMessages(
    invalFunction: Option<unsafe extern "C" fn(msg: *mut SharedInvalidationMessage)>,
    resetFunction: Option<unsafe extern "C" fn()>,
) {
    pg_func!(ReceiveSharedInvalidMessages);

    /* Deal with any messages still pending from an outer recursion */
    while read_volatile(&raw const nextmsg) < read_volatile(&raw const nummsgs) {
        /* messages[nextmsg++] */
        let idx: c_int = read_volatile(&raw const nextmsg);
        write_volatile(&raw mut nextmsg, idx + 1);
        let mut msg: SharedInvalidationMessage = *messages_at(idx);

        SharedInvalidMessageCounter = SharedInvalidMessageCounter.wrapping_add(1);
        invalFunction.unwrap_unchecked()(&raw mut msg);
    }

    loop {
        let getResult: c_int;

        /* nextmsg = nummsgs = 0; */
        write_volatile(&raw mut nummsgs, 0);
        write_volatile(&raw mut nextmsg, 0);

        /* Try to get some more messages */
        getResult = SIGetDataEntries(
            (&raw mut messages).cast::<SharedInvalidationMessage>(),
            MAXINVALMSGS,
        );

        if getResult < 0 {
            /* got a reset message */
            elog!(DEBUG4, "cache state reset");
            SharedInvalidMessageCounter = SharedInvalidMessageCounter.wrapping_add(1);
            resetFunction.unwrap_unchecked()();
            break; /* nothing more to do */
        }

        /* Process them, being wary that a recursive call might eat some */
        write_volatile(&raw mut nextmsg, 0);
        write_volatile(&raw mut nummsgs, getResult);

        while read_volatile(&raw const nextmsg) < read_volatile(&raw const nummsgs) {
            /* messages[nextmsg++] */
            let idx: c_int = read_volatile(&raw const nextmsg);
            write_volatile(&raw mut nextmsg, idx + 1);
            let mut msg: SharedInvalidationMessage = *messages_at(idx);

            SharedInvalidMessageCounter = SharedInvalidMessageCounter.wrapping_add(1);
            invalFunction.unwrap_unchecked()(&raw mut msg);
        }

        /*
         * We only need to loop if the last SIGetDataEntries call (which might
         * have been within a recursive call) returned a full buffer.
         */
        if read_volatile(&raw const nummsgs) != MAXINVALMSGS {
            break;
        }
    }

    /*
     * We are now caught up.  If we received a catchup signal, reset that
     * flag, and call SICleanupQueue().  This is not so much because we need
     * to flush dead messages right now, as that we want to pass on the
     * catchup signal to the next slowest backend.  "Daisy chaining" the
     * catchup signal this way avoids creating spikes in system load for what
     * should be just a background maintenance activity.
     */
    if read_volatile(&raw const catchupInterruptPending) != 0 {
        write_volatile(&raw mut catchupInterruptPending, false as sig_atomic_t);
        elog!(DEBUG4, "sinval catchup complete, cleaning queue");
        SICleanupQueue(false, 0);
    }
}

/*
 * HandleCatchupInterrupt
 *
 * This is called when PROCSIG_CATCHUP_INTERRUPT is received.
 *
 * We used to directly call ProcessCatchupEvent directly when idle. These days
 * we just set a flag to do it later and notify the process of that fact by
 * setting the process's latch.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleCatchupInterrupt() {
    /*
     * Note: this is called by a SIGNAL HANDLER. You must be very wary what
     * you do here.
     */

    write_volatile(&raw mut catchupInterruptPending, true as sig_atomic_t);

    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * ProcessCatchupInterrupt
 *
 * The portion of catchup interrupt handling that runs outside of the signal
 * handler, which allows it to actually process pending invalidations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessCatchupInterrupt() {
    pg_func!(ProcessCatchupInterrupt);
    while read_volatile(&raw const catchupInterruptPending) != 0 {
        /*
         * What we need to do here is cause ReceiveSharedInvalidMessages() to
         * run, which will do the necessary work and also reset the
         * catchupInterruptPending flag.  If we are inside a transaction we
         * can just call AcceptInvalidationMessages() to do this.  If we
         * aren't, we start and immediately end a transaction; the call to
         * AcceptInvalidationMessages() happens down inside transaction start.
         *
         * It is awfully tempting to just call AcceptInvalidationMessages()
         * without the rest of the xact start/stop overhead, and I think that
         * would actually work in the normal case; but I am not sure that
         * things would clean up nicely if we got an error partway through.
         */
        if IsTransactionOrTransactionBlock() {
            elog!(DEBUG4, "ProcessCatchupEvent inside transaction");
            AcceptInvalidationMessages();
        } else {
            elog!(DEBUG4, "ProcessCatchupEvent outside transaction");
            StartTransactionCommand();
            CommitTransactionCommand();
        }
    }
}
