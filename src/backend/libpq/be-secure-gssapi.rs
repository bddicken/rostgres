/*-------------------------------------------------------------------------
 *
 * be-secure-gssapi.rs
 *  GSSAPI encryption support
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *  src/backend/libpq/be-secure-gssapi.rs
 *
 * Ported from be-secure-gssapi.c.  Compiled where the C is, under
 * ENABLE_GSS (crate.rs).  The GSSAPI functions, types and constants come
 * from the bindings of <gssapi/gssapi.h> (libpq/pg-gssapi.h); GSS_ERROR()
 * and the GSS_C_NO_ constants have twins in pg_sys's libc.rs.
 *
 * The buffer cursors are ints, as in the C, and the lengths they are
 * compared with and advanced by are size_t or ssize_t: each mixed
 * comparison and compound assignment is written with the C's usual
 * arithmetic conversions, the sum computed in the wider type and converted
 * back to int, with wrapping operations where a length comes from the
 * peer or the GSSAPI library.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{GSS_C_NO_CHANNEL_BINDINGS, GSS_C_NO_CREDENTIAL, GSS_ERROR, errno, memcpy};
use pg_sys::*;

pg_check_decl!(be_gssapi_write(_, _, _));
pg_check_decl!(be_gssapi_read(_, _, _));
pg_check_decl!(secure_open_gssapi(_));
pg_check_decl!(be_gssapi_get_auth(_));
pg_check_decl!(be_gssapi_get_enc(_));
pg_check_decl!(be_gssapi_get_princ(_));
pg_check_decl!(be_gssapi_get_delegation(_));

/*
 * Handle the encryption/decryption of data using GSSAPI.
 *
 * In the encrypted data stream on the wire, we break up the data
 * into packets where each packet starts with a uint32-size length
 * word (in network byte order), then encrypted data of that length
 * immediately following.  Decryption yields the same data stream
 * that would appear when not using encryption.
 *
 * Encrypted data typically ends up being larger than the same data
 * unencrypted, so we use fixed-size buffers for handling the
 * encryption/decryption which are larger than PQComm's buffer will
 * typically be to minimize the times where we have to make multiple
 * packets (and therefore multiple recv/send calls for a single
 * read/write call to us).
 *
 * NOTE: The client and server have to agree on the max packet size,
 * because we have to pass an entire packet to GSSAPI at a time and we
 * don't want the other side to send arbitrarily huge packets as we
 * would have to allocate memory for them to then pass them to GSSAPI.
 *
 * Therefore, this #define is effectively part of the protocol
 * spec and can't ever be changed.
 */
const PQ_GSS_MAX_PACKET_SIZE: c_int = 16384; /* includes uint32 header word */

/*
 * However, during the authentication exchange we must cope with whatever
 * message size the GSSAPI library wants to send (because our protocol
 * doesn't support splitting those messages).  Depending on configuration
 * those messages might be as much as 64kB.
 */
const PQ_GSS_AUTH_BUFFER_SIZE: c_int = 65536; /* includes uint32 header word */

/*
 * Since we manage at most one GSS-encrypted connection per backend,
 * we can just keep all this state in static variables.  The char *
 * variables point to buffers that are allocated once and re-used.
 */
static mut PqGSSSendBuffer: *mut c_char = null_mut(); /* Encrypted data waiting to be sent */
static mut PqGSSSendLength: c_int = 0; /* End of data available in PqGSSSendBuffer */
static mut PqGSSSendNext: c_int = 0; /* Next index to send a byte from
 * PqGSSSendBuffer */
static mut PqGSSSendConsumed: c_int = 0; /* Number of source bytes encrypted but not
 * yet reported as sent */

static mut PqGSSRecvBuffer: *mut c_char = null_mut(); /* Received, encrypted data */
static mut PqGSSRecvLength: c_int = 0; /* End of data available in PqGSSRecvBuffer */

static mut PqGSSResultBuffer: *mut c_char = null_mut(); /* Decryption of data in gss_RecvBuffer */
static mut PqGSSResultLength: c_int = 0; /* End of data available in PqGSSResultBuffer */
static mut PqGSSResultNext: c_int = 0; /* Next index to read a byte from
 * PqGSSResultBuffer */

static mut PqGSSMaxPktSize: uint32 = 0; /* Maximum size we can encrypt and fit the
 * results into our output buffer */

/*
 * Attempt to write len bytes of data from ptr to a GSSAPI-encrypted connection.
 *
 * The connection must be already set up for GSSAPI encryption (i.e., GSSAPI
 * transport negotiation is complete).
 *
 * On success, returns the number of data bytes consumed (possibly less than
 * len).  On failure, returns -1 with errno set appropriately.  For retryable
 * errors, caller should call again (passing the same or more data) once the
 * socket is ready.
 *
 * Dealing with fatal errors here is a bit tricky: we can't invoke elog(FATAL)
 * since it would try to write to the client, probably resulting in infinite
 * recursion.  Instead, use elog(COMMERROR) to log extra info about the
 * failure if necessary, and then return an errno indicating connection loss.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_write(port: *mut Port, ptr: *const c_void, len: usize) -> isize {
    pg_func!(be_gssapi_write);
    let mut major: OM_uint32;
    let mut minor: OM_uint32 = 0;
    let mut input: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
    let mut output: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
    let mut bytes_to_encrypt: usize;
    let mut bytes_encrypted: usize;
    let gctx: gss_ctx_id_t = (*(*port).gss).ctx;

    /*
     * When we get a retryable failure, we must not tell the caller we have
     * successfully transmitted everything, else it won't retry.  For
     * simplicity, we claim we haven't transmitted anything until we have
     * successfully transmitted all "len" bytes.  Between calls, the amount of
     * the current input data that's already been encrypted and placed into
     * PqGSSSendBuffer (and perhaps transmitted) is remembered in
     * PqGSSSendConsumed.  On a retry, the caller *must* be sending that data
     * again, so if it offers a len less than that, something is wrong.
     *
     * Note: it may seem attractive to report partial write completion once
     * we've successfully sent any encrypted packets.  However, doing that
     * expands the state space of this processing and has been responsible for
     * bugs in the past (cf. commit d053a879b).  We won't save much,
     * typically, by letting callers discard data early, so don't risk it.
     */
    if len < PqGSSSendConsumed as usize {
        elog!(
            COMMERROR,
            "GSSAPI caller failed to retransmit all data needing to be retried"
        );
        *errno() = ECONNRESET;
        return -1;
    }

    /* Discount whatever source data we already encrypted. */
    bytes_to_encrypt = len.wrapping_sub(PqGSSSendConsumed as usize);
    bytes_encrypted = PqGSSSendConsumed as usize;

    /*
     * Loop through encrypting data and sending it out until it's all done or
     * secure_raw_write() complains (which would likely mean that the socket
     * is non-blocking and the requested send() would block, or there was some
     * kind of actual error).
     */
    while bytes_to_encrypt != 0 || PqGSSSendLength != 0 {
        let mut conf_state: c_int = 0;
        let netlen: uint32;

        /*
         * Check if we have data in the encrypted output buffer that needs to
         * be sent (possibly left over from a previous call), and if so, try
         * to send it.  If we aren't able to, return that fact back up to the
         * caller.
         */
        if PqGSSSendLength != 0 {
            let ret: isize;
            let amount: isize = (PqGSSSendLength - PqGSSSendNext) as isize;

            ret = secure_raw_write(
                port,
                PqGSSSendBuffer.offset(PqGSSSendNext as isize) as *const c_void,
                amount as usize,
            );
            if ret <= 0 {
                return ret;
            }

            /*
             * Check if this was a partial write, and if so, move forward that
             * far in our buffer and try again.
             */
            if ret < amount {
                PqGSSSendNext = (PqGSSSendNext as isize).wrapping_add(ret) as c_int;
                continue;
            }

            /* We've successfully sent whatever data was in the buffer. */
            PqGSSSendNext = 0;
            PqGSSSendLength = PqGSSSendNext;
        }

        /*
         * Check if there are any bytes left to encrypt.  If not, we're done.
         */
        if bytes_to_encrypt == 0 {
            break;
        }

        /*
         * Check how much we are being asked to send, if it's too much, then
         * we will have to loop and possibly be called multiple times to get
         * through all the data.
         */
        if bytes_to_encrypt > PqGSSMaxPktSize as usize {
            (*input.as_mut_ptr()).length = PqGSSMaxPktSize as usize;
        } else {
            (*input.as_mut_ptr()).length = bytes_to_encrypt;
        }

        (*input.as_mut_ptr()).value = (ptr as *mut c_char).add(bytes_encrypted) as *mut c_void;

        (*output.as_mut_ptr()).value = null_mut();
        (*output.as_mut_ptr()).length = 0;

        /*
         * Create the next encrypted packet.  Any failure here is considered a
         * hard failure, so we return -1 even if some data has been sent.
         */
        major = gss_wrap(
            &raw mut minor,
            gctx,
            1,
            GSS_C_QOP_DEFAULT as gss_qop_t,
            input.as_mut_ptr(),
            &raw mut conf_state,
            output.as_mut_ptr(),
        );
        if major != GSS_S_COMPLETE as OM_uint32 {
            pg_GSS_error(gettext(c"GSSAPI wrap error".as_ptr()), major, minor);
            *errno() = ECONNRESET;
            return -1;
        }
        if conf_state == 0 {
            ereport!(
                COMMERROR,
                errmsg!("outgoing GSSAPI message would not use confidentiality")
            );
            *errno() = ECONNRESET;
            return -1;
        }
        if (*output.as_ptr()).length
            > (PQ_GSS_MAX_PACKET_SIZE as usize).wrapping_sub(size_of::<uint32>())
        {
            ereport!(
                COMMERROR,
                errmsg!(
                    "server tried to send oversize GSSAPI packet (%zu > %zu)",
                    (*output.as_ptr()).length,
                    (PQ_GSS_MAX_PACKET_SIZE as usize).wrapping_sub(size_of::<uint32>())
                )
            );
            *errno() = ECONNRESET;
            return -1;
        }

        bytes_encrypted = bytes_encrypted.wrapping_add((*input.as_ptr()).length);
        bytes_to_encrypt = bytes_to_encrypt.wrapping_sub((*input.as_ptr()).length);
        PqGSSSendConsumed =
            (PqGSSSendConsumed as usize).wrapping_add((*input.as_ptr()).length) as c_int;

        /* 4 network-order bytes of length, then payload */
        netlen = pg_hton32((*output.as_ptr()).length as uint32);
        memcpy(
            PqGSSSendBuffer.offset(PqGSSSendLength as isize) as *mut c_void,
            &raw const netlen as *const c_void,
            size_of::<uint32>(),
        );
        PqGSSSendLength = (PqGSSSendLength as usize).wrapping_add(size_of::<uint32>()) as c_int;

        memcpy(
            PqGSSSendBuffer.offset(PqGSSSendLength as isize) as *mut c_void,
            (*output.as_ptr()).value,
            (*output.as_ptr()).length,
        );
        PqGSSSendLength =
            (PqGSSSendLength as usize).wrapping_add((*output.as_ptr()).length) as c_int;

        /* Release buffer storage allocated by GSSAPI */
        gss_release_buffer(&raw mut minor, output.as_mut_ptr());
    }

    /* If we get here, our counters should all match up. */
    Assert!(len == PqGSSSendConsumed as usize);
    Assert!(len == bytes_encrypted);

    /* We're reporting all the data as sent, so reset PqGSSSendConsumed. */
    PqGSSSendConsumed = 0;

    bytes_encrypted as isize
}

/*
 * Read up to len bytes of data into ptr from a GSSAPI-encrypted connection.
 *
 * The connection must be already set up for GSSAPI encryption (i.e., GSSAPI
 * transport negotiation is complete).
 *
 * Returns the number of data bytes read, or on failure, returns -1
 * with errno set appropriately.  For retryable errors, caller should call
 * again once the socket is ready.
 *
 * We treat fatal errors the same as in be_gssapi_write(), even though the
 * argument about infinite recursion doesn't apply here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_read(port: *mut Port, ptr: *mut c_void, len: usize) -> isize {
    pg_func!(be_gssapi_read);
    let mut major: OM_uint32;
    let mut minor: OM_uint32 = 0;
    let mut input: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
    let mut output: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
    let mut ret: isize;
    let mut bytes_returned: usize = 0;
    let gctx: gss_ctx_id_t = (*(*port).gss).ctx;

    /*
     * The plan here is to read one incoming encrypted packet into
     * PqGSSRecvBuffer, decrypt it into PqGSSResultBuffer, and then dole out
     * data from there to the caller.  When we exhaust the current input
     * packet, read another.
     */
    while bytes_returned < len {
        let mut conf_state: c_int = 0;

        /* Check if we have data in our buffer that we can return immediately */
        if PqGSSResultNext < PqGSSResultLength {
            let bytes_in_buffer: usize = (PqGSSResultLength - PqGSSResultNext) as usize;
            let bytes_to_copy: usize = Min(bytes_in_buffer, len - bytes_returned);

            /*
             * Copy the data from our result buffer into the caller's buffer,
             * at the point where we last left off filling their buffer.
             */
            memcpy(
                (ptr as *mut c_char).add(bytes_returned) as *mut c_void,
                PqGSSResultBuffer.offset(PqGSSResultNext as isize) as *const c_void,
                bytes_to_copy,
            );
            PqGSSResultNext = (PqGSSResultNext as usize).wrapping_add(bytes_to_copy) as c_int;
            bytes_returned = bytes_returned.wrapping_add(bytes_to_copy);

            /*
             * At this point, we've either filled the caller's buffer or
             * emptied our result buffer.  Either way, return to caller.  In
             * the second case, we could try to read another encrypted packet,
             * but the odds are good that there isn't one available.  (If this
             * isn't true, we chose too small a max packet size.)  In any
             * case, there's no harm letting the caller process the data we've
             * already returned.
             */
            break;
        }

        /* Result buffer is empty, so reset buffer pointers */
        PqGSSResultNext = 0;
        PqGSSResultLength = PqGSSResultNext;

        /*
         * Because we chose above to return immediately as soon as we emit
         * some data, bytes_returned must be zero at this point.  Therefore
         * the failure exits below can just return -1 without worrying about
         * whether we already emitted some data.
         */
        Assert!(bytes_returned == 0);

        /*
         * At this point, our result buffer is empty with more bytes being
         * requested to be read.  We are now ready to load the next packet and
         * decrypt it (entirely) into our result buffer.
         */

        /* Collect the length if we haven't already */
        if (PqGSSRecvLength as usize) < size_of::<uint32>() {
            ret = secure_raw_read(
                port,
                PqGSSRecvBuffer.offset(PqGSSRecvLength as isize) as *mut c_void,
                size_of::<uint32>().wrapping_sub(PqGSSRecvLength as usize),
            );

            /* If ret <= 0, secure_raw_read already set the correct errno */
            if ret <= 0 {
                return ret;
            }

            PqGSSRecvLength = (PqGSSRecvLength as isize).wrapping_add(ret) as c_int;

            /* If we still haven't got the length, return to the caller */
            if (PqGSSRecvLength as usize) < size_of::<uint32>() {
                *errno() = EWOULDBLOCK;
                return -1;
            }
        }

        /* Decode the packet length and check for overlength packet */
        (*input.as_mut_ptr()).length = pg_ntoh32(*(PqGSSRecvBuffer as *mut uint32)) as usize;

        if (*input.as_ptr()).length
            > (PQ_GSS_MAX_PACKET_SIZE as usize).wrapping_sub(size_of::<uint32>())
        {
            ereport!(
                COMMERROR,
                errmsg!(
                    "oversize GSSAPI packet sent by the client (%zu > %zu)",
                    (*input.as_ptr()).length,
                    (PQ_GSS_MAX_PACKET_SIZE as usize).wrapping_sub(size_of::<uint32>())
                )
            );
            *errno() = ECONNRESET;
            return -1;
        }

        /*
         * Read as much of the packet as we are able to on this call into
         * wherever we left off from the last time we were called.
         */
        ret = secure_raw_read(
            port,
            PqGSSRecvBuffer.offset(PqGSSRecvLength as isize) as *mut c_void,
            (*input.as_ptr())
                .length
                .wrapping_sub((PqGSSRecvLength as usize).wrapping_sub(size_of::<uint32>())),
        );
        /* If ret <= 0, secure_raw_read already set the correct errno */
        if ret <= 0 {
            return ret;
        }

        PqGSSRecvLength = (PqGSSRecvLength as isize).wrapping_add(ret) as c_int;

        /* If we don't yet have the whole packet, return to the caller */
        if (PqGSSRecvLength as usize).wrapping_sub(size_of::<uint32>()) < (*input.as_ptr()).length {
            *errno() = EWOULDBLOCK;
            return -1;
        }

        /*
         * We now have the full packet and we can perform the decryption and
         * refill our result buffer, then loop back up to pass data back to
         * the caller.
         */
        (*output.as_mut_ptr()).value = null_mut();
        (*output.as_mut_ptr()).length = 0;
        (*input.as_mut_ptr()).value = PqGSSRecvBuffer.add(size_of::<uint32>()) as *mut c_void;

        major = gss_unwrap(
            &raw mut minor,
            gctx,
            input.as_mut_ptr(),
            output.as_mut_ptr(),
            &raw mut conf_state,
            null_mut(),
        );
        if major != GSS_S_COMPLETE as OM_uint32 {
            pg_GSS_error(gettext(c"GSSAPI unwrap error".as_ptr()), major, minor);
            *errno() = ECONNRESET;
            return -1;
        }
        if conf_state == 0 {
            ereport!(
                COMMERROR,
                errmsg!("incoming GSSAPI message did not use confidentiality")
            );
            *errno() = ECONNRESET;
            return -1;
        }

        memcpy(
            PqGSSResultBuffer as *mut c_void,
            (*output.as_ptr()).value,
            (*output.as_ptr()).length,
        );
        PqGSSResultLength = (*output.as_ptr()).length as c_int;

        /* Our receive buffer is now empty, reset it */
        PqGSSRecvLength = 0;

        /* Release buffer storage allocated by GSSAPI */
        gss_release_buffer(&raw mut minor, output.as_mut_ptr());
    }

    bytes_returned as isize
}

/*
 * Read the specified number of bytes off the wire, waiting using
 * WaitLatchOrSocket if we would block.
 *
 * Results are read into PqGSSRecvBuffer.
 *
 * Will always return either -1, to indicate a permanent error, or len.
 */
unsafe fn read_or_wait(port: *mut Port, len: isize) -> isize {
    let mut ret: isize;

    /*
     * Keep going until we either read in everything we were asked to, or we
     * error out.
     */
    while (PqGSSRecvLength as isize) < len {
        ret = secure_raw_read(
            port,
            PqGSSRecvBuffer.offset(PqGSSRecvLength as isize) as *mut c_void,
            len.wrapping_sub(PqGSSRecvLength as isize) as usize,
        );

        /*
         * If we got back an error and it wasn't just
         * EWOULDBLOCK/EAGAIN/EINTR, then give up.
         */
        if ret < 0 && !(*errno() == EWOULDBLOCK || *errno() == EAGAIN || *errno() == EINTR) {
            return -1;
        }

        /*
         * Ok, we got back either a positive value, zero, or a negative result
         * indicating we should retry.
         *
         * If it was zero or negative, then we wait on the socket to be
         * readable again.
         */
        if ret <= 0 {
            WaitLatchOrSocket(
                null_mut(),
                WL_SOCKET_READABLE | WL_EXIT_ON_PM_DEATH,
                (*port).sock,
                0,
                WAIT_EVENT_GSS_OPEN_SERVER,
            );

            /*
             * If we got back zero bytes, and then waited on the socket to be
             * readable and got back zero bytes on a second read, then this is
             * EOF and the client hung up on us.
             *
             * If we did get data here, then we can just fall through and
             * handle it just as if we got data the first time.
             *
             * Otherwise loop back to the top and try again.
             */
            if ret == 0 {
                ret = secure_raw_read(
                    port,
                    PqGSSRecvBuffer.offset(PqGSSRecvLength as isize) as *mut c_void,
                    len.wrapping_sub(PqGSSRecvLength as isize) as usize,
                );
                if ret == 0 {
                    return -1;
                }
            }
            if ret < 0 {
                continue;
            }
        }

        PqGSSRecvLength = (PqGSSRecvLength as isize).wrapping_add(ret) as c_int;
    }

    len
}

/*
 * Start up a GSSAPI-encrypted connection.  This performs GSSAPI
 * authentication; after this function completes, it is safe to call
 * be_gssapi_read and be_gssapi_write.  Returns -1 and logs on failure;
 * otherwise, returns 0 and marks the connection as ready for GSSAPI
 * encryption.
 *
 * Note that unlike the be_gssapi_read/be_gssapi_write functions, this
 * function WILL block on the socket to be ready for read/write (using
 * WaitLatchOrSocket) as appropriate while establishing the GSSAPI
 * session.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_open_gssapi(port: *mut Port) -> isize {
    pg_func!(secure_open_gssapi);
    let mut complete_next: bool = false;
    let mut major: OM_uint32;
    let mut minor: OM_uint32 = 0;
    let mut delegated_creds: gss_cred_id_t;

    INJECTION_POINT(c"backend-gssapi-startup".as_ptr(), null_mut());

    /*
     * Allocate subsidiary Port data for GSSAPI operations.
     */
    (*port).gss =
        MemoryContextAllocZero(TopMemoryContext, size_of::<pg_gssinfo>()) as *mut pg_gssinfo;

    delegated_creds = GSS_C_NO_CREDENTIAL;
    (*(*port).gss).delegated_creds = false;

    /*
     * Allocate buffers and initialize state variables.  By malloc'ing the
     * buffers at this point, we avoid wasting static data space in processes
     * that will never use them, and we ensure that the buffers are
     * sufficiently aligned for the length-word accesses that we do in some
     * places in this file.
     *
     * We'll use PQ_GSS_AUTH_BUFFER_SIZE-sized buffers until transport
     * negotiation is complete, then switch to PQ_GSS_MAX_PACKET_SIZE.
     */
    PqGSSSendBuffer = malloc(PQ_GSS_AUTH_BUFFER_SIZE as _) as *mut c_char;
    PqGSSRecvBuffer = malloc(PQ_GSS_AUTH_BUFFER_SIZE as _) as *mut c_char;
    PqGSSResultBuffer = malloc(PQ_GSS_AUTH_BUFFER_SIZE as _) as *mut c_char;
    if PqGSSSendBuffer.is_null() || PqGSSRecvBuffer.is_null() || PqGSSResultBuffer.is_null() {
        ereport!(
            FATAL,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }
    PqGSSSendConsumed = 0;
    PqGSSSendNext = PqGSSSendConsumed;
    PqGSSSendLength = PqGSSSendNext;
    PqGSSResultNext = 0;
    PqGSSResultLength = PqGSSResultNext;
    PqGSSRecvLength = PqGSSResultLength;

    /*
     * Use the configured keytab, if there is one.  As we now require MIT
     * Kerberos, we might consider using the credential store extensions in
     * the future instead of the environment variable.
     */
    if !pg_krb_server_keyfile.is_null() && *pg_krb_server_keyfile != 0 {
        if setenv(c"KRB5_KTNAME".as_ptr(), pg_krb_server_keyfile, 1) != 0 {
            /* The only likely failure cause is OOM, so use that errcode */
            ereport!(
                FATAL,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("could not set environment: %m")
            );
        }
    }

    loop {
        let mut ret: isize;
        let mut input: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
        /* output = GSS_C_EMPTY_BUFFER, which is {0, NULL} */
        let mut output: gss_buffer_desc = gss_buffer_desc {
            length: 0,
            value: null_mut(),
        };

        /*
         * The client always sends first, so try to go ahead and read the
         * length and wait on the socket to be readable again if that fails.
         */
        ret = read_or_wait(port, size_of::<uint32>() as isize);
        if ret < 0 {
            return ret;
        }

        /*
         * Get the length for this packet from the length header.
         */
        (*input.as_mut_ptr()).length = pg_ntoh32(*(PqGSSRecvBuffer as *mut uint32)) as usize;

        /* Done with the length, reset our buffer */
        PqGSSRecvLength = 0;

        /*
         * During initialization, packets are always fully consumed and
         * shouldn't ever be over PQ_GSS_AUTH_BUFFER_SIZE in total length.
         *
         * Verify on our side that the client doesn't do something funny.
         */
        if (*input.as_ptr()).length
            > (PQ_GSS_AUTH_BUFFER_SIZE as usize).wrapping_sub(size_of::<uint32>())
        {
            ereport!(
                COMMERROR,
                errmsg!(
                    "oversize GSSAPI packet sent by the client (%zu > %zu)",
                    (*input.as_ptr()).length,
                    (PQ_GSS_AUTH_BUFFER_SIZE as usize).wrapping_sub(size_of::<uint32>())
                )
            );
            return -1;
        }

        /*
         * Get the rest of the packet so we can pass it to GSSAPI to accept
         * the context.
         */
        ret = read_or_wait(port, (*input.as_ptr()).length as isize);
        if ret < 0 {
            return ret;
        }

        (*input.as_mut_ptr()).value = PqGSSRecvBuffer as *mut c_void;

        /* Process incoming data.  (The client sends first.) */
        major = gss_accept_sec_context(
            &raw mut minor,
            &raw mut (*(*port).gss).ctx,
            GSS_C_NO_CREDENTIAL,
            input.as_mut_ptr(),
            GSS_C_NO_CHANNEL_BINDINGS,
            &raw mut (*(*port).gss).name,
            null_mut(),
            &raw mut output,
            null_mut(),
            null_mut(),
            if pg_gss_accept_delegation {
                &raw mut delegated_creds
            } else {
                null_mut()
            },
        );

        if GSS_ERROR(major) != 0 {
            pg_GSS_error(
                gettext(c"could not accept GSSAPI security context".as_ptr()),
                major,
                minor,
            );
            gss_release_buffer(&raw mut minor, &raw mut output);
            return -1;
        } else if major & GSS_S_CONTINUE_NEEDED as OM_uint32 == 0 {
            /*
             * rfc2744 technically permits context negotiation to be complete
             * both with and without a packet to be sent.
             */
            complete_next = true;
        }

        if delegated_creds != GSS_C_NO_CREDENTIAL {
            pg_store_delegated_credential(delegated_creds);
            (*(*port).gss).delegated_creds = true;
        }

        /* Done handling the incoming packet, reset our buffer */
        PqGSSRecvLength = 0;

        /*
         * Check if we have data to send and, if we do, make sure to send it
         * all
         */
        if output.length > 0 {
            let netlen: uint32 = pg_hton32(output.length as uint32);

            if output.length > (PQ_GSS_AUTH_BUFFER_SIZE as usize).wrapping_sub(size_of::<uint32>())
            {
                ereport!(
                    COMMERROR,
                    errmsg!(
                        "server tried to send oversize GSSAPI packet (%zu > %zu)",
                        output.length,
                        (PQ_GSS_AUTH_BUFFER_SIZE as usize).wrapping_sub(size_of::<uint32>())
                    )
                );
                gss_release_buffer(&raw mut minor, &raw mut output);
                return -1;
            }

            memcpy(
                PqGSSSendBuffer as *mut c_void,
                &raw const netlen as *const c_void,
                size_of::<uint32>(),
            );
            PqGSSSendLength = (PqGSSSendLength as usize).wrapping_add(size_of::<uint32>()) as c_int;

            memcpy(
                PqGSSSendBuffer.offset(PqGSSSendLength as isize) as *mut c_void,
                output.value,
                output.length,
            );
            PqGSSSendLength = (PqGSSSendLength as usize).wrapping_add(output.length) as c_int;

            /* we don't bother with PqGSSSendConsumed here */

            while PqGSSSendNext < PqGSSSendLength {
                ret = secure_raw_write(
                    port,
                    PqGSSSendBuffer.offset(PqGSSSendNext as isize) as *const c_void,
                    (PqGSSSendLength - PqGSSSendNext) as usize,
                );

                /*
                 * If we got back an error and it wasn't just
                 * EWOULDBLOCK/EAGAIN/EINTR, then give up.
                 */
                if ret < 0 && !(*errno() == EWOULDBLOCK || *errno() == EAGAIN || *errno() == EINTR)
                {
                    gss_release_buffer(&raw mut minor, &raw mut output);
                    return -1;
                }

                /* Wait and retry if we couldn't write yet */
                if ret <= 0 {
                    WaitLatchOrSocket(
                        null_mut(),
                        WL_SOCKET_WRITEABLE | WL_EXIT_ON_PM_DEATH,
                        (*port).sock,
                        0,
                        WAIT_EVENT_GSS_OPEN_SERVER,
                    );
                    continue;
                }

                PqGSSSendNext = (PqGSSSendNext as isize).wrapping_add(ret) as c_int;
            }

            /* Done sending the packet, reset our buffer */
            PqGSSSendNext = 0;
            PqGSSSendLength = PqGSSSendNext;

            gss_release_buffer(&raw mut minor, &raw mut output);
        }

        /*
         * If we got back that the connection is finished being set up, now
         * that we've sent the last packet, exit our loop.
         */
        if complete_next {
            break;
        }
    }

    /*
     * Release the large authentication buffers and allocate the ones we want
     * for normal operation.
     */
    free(PqGSSSendBuffer as *mut c_void);
    free(PqGSSRecvBuffer as *mut c_void);
    free(PqGSSResultBuffer as *mut c_void);
    PqGSSSendBuffer = malloc(PQ_GSS_MAX_PACKET_SIZE as _) as *mut c_char;
    PqGSSRecvBuffer = malloc(PQ_GSS_MAX_PACKET_SIZE as _) as *mut c_char;
    PqGSSResultBuffer = malloc(PQ_GSS_MAX_PACKET_SIZE as _) as *mut c_char;
    if PqGSSSendBuffer.is_null() || PqGSSRecvBuffer.is_null() || PqGSSResultBuffer.is_null() {
        ereport!(
            FATAL,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }
    PqGSSSendConsumed = 0;
    PqGSSSendNext = PqGSSSendConsumed;
    PqGSSSendLength = PqGSSSendNext;
    PqGSSResultNext = 0;
    PqGSSResultLength = PqGSSResultNext;
    PqGSSRecvLength = PqGSSResultLength;

    /*
     * Determine the max packet size which will fit in our buffer, after
     * accounting for the length.  be_gssapi_write will need this.
     */
    major = gss_wrap_size_limit(
        &raw mut minor,
        (*(*port).gss).ctx,
        1,
        GSS_C_QOP_DEFAULT as gss_qop_t,
        (PQ_GSS_MAX_PACKET_SIZE as usize).wrapping_sub(size_of::<uint32>()) as OM_uint32,
        &raw mut PqGSSMaxPktSize,
    );

    if GSS_ERROR(major) != 0 {
        pg_GSS_error(gettext(c"GSSAPI size check error".as_ptr()), major, minor);
        return -1;
    }

    (*(*port).gss).enc = true;

    0
}

/*
 * Return if GSSAPI authentication was used on this connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_get_auth(port: *mut Port) -> bool {
    if port.is_null() || (*port).gss.is_null() {
        return false;
    }

    (*(*port).gss).auth
}

/*
 * Return if GSSAPI encryption is enabled and being used on this connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_get_enc(port: *mut Port) -> bool {
    if port.is_null() || (*port).gss.is_null() {
        return false;
    }

    (*(*port).gss).enc
}

/*
 * Return the GSSAPI principal used for authentication on this connection
 * (NULL if we did not perform GSSAPI authentication).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_get_princ(port: *mut Port) -> *const c_char {
    if port.is_null() || (*port).gss.is_null() {
        return null();
    }

    (*(*port).gss).princ
}

/*
 * Return if GSSAPI delegated credentials were included on this
 * connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_gssapi_get_delegation(port: *mut Port) -> bool {
    if port.is_null() || (*port).gss.is_null() {
        return false;
    }

    (*(*port).gss).delegated_creds
}
