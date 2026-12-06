/*-------------------------------------------------------------------------
 *
 *	  EUC_JP and SJIS
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/euc_jp_and_sjis/euc_jp_and_sjis.rs
 *
 * Ported from euc_jp_and_sjis.c, with the table of sjis.map, which it
 * includes.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ushort};

use pg_sys::*;

/*
 * SJIS alternative code.
 * this code is used if a mapping EUC -> SJIS is not defined.
 */
const PGSJISALTCODE: c_int = 0x81ac;
const PGEUCALTCODE: c_int = 0xa2ae;

/*
 * conversion table between SJIS UDC (IBM kanji) and EUC_JP
 */
/* #include "sjis.map": the table it defines, ported here */

/* the C's anonymous struct type of ibmkanji[] */
#[repr(C)]
struct ibmkanji_entry {
    nec: c_ushort,  /* SJIS UDC (NEC selection IBM kanji) */
    sjis: c_ushort, /* SJIS UDC (IBM kanji) */
    euc: c_int,     /* EUC_JP */
}

#[rustfmt::skip]
static ibmkanji: [ibmkanji_entry; 389] = [
    ibmkanji_entry { nec: 0xEEEF, sjis: 0xfa40, euc: 0x8ff3f3 },
    ibmkanji_entry { nec: 0xEEF0, sjis: 0xfa41, euc: 0x8ff3f4 },
    ibmkanji_entry { nec: 0xEEF1, sjis: 0xfa42, euc: 0x8ff3f5 },
    ibmkanji_entry { nec: 0xEEF2, sjis: 0xfa43, euc: 0x8ff3f6 },
    ibmkanji_entry { nec: 0xEEF3, sjis: 0xfa44, euc: 0x8ff3f7 },
    ibmkanji_entry { nec: 0xEEF4, sjis: 0xfa45, euc: 0x8ff3f8 },
    ibmkanji_entry { nec: 0xEEF5, sjis: 0xfa46, euc: 0x8ff3f9 },
    ibmkanji_entry { nec: 0xEEF6, sjis: 0xfa47, euc: 0x8ff3fa },
    ibmkanji_entry { nec: 0xEEF7, sjis: 0xfa48, euc: 0x8ff3fb },
    ibmkanji_entry { nec: 0xEEF8, sjis: 0xfa49, euc: 0x8ff3fc },
    ibmkanji_entry { nec: 0x8754, sjis: 0xfa4a, euc: 0x8ff3fd },
    ibmkanji_entry { nec: 0x8755, sjis: 0xfa4b, euc: 0x8ff3fe },
    ibmkanji_entry { nec: 0x8756, sjis: 0xfa4c, euc: 0x8ff4a1 },
    ibmkanji_entry { nec: 0x8757, sjis: 0xfa4d, euc: 0x8ff4a2 },
    ibmkanji_entry { nec: 0x8758, sjis: 0xfa4e, euc: 0x8ff4a3 },
    ibmkanji_entry { nec: 0x8759, sjis: 0xfa4f, euc: 0x8ff4a4 },
    ibmkanji_entry { nec: 0x875A, sjis: 0xfa50, euc: 0x8ff4a5 },
    ibmkanji_entry { nec: 0x875B, sjis: 0xfa51, euc: 0x8ff4a6 },
    ibmkanji_entry { nec: 0x875C, sjis: 0xfa52, euc: 0x8ff4a7 },
    ibmkanji_entry { nec: 0x875D, sjis: 0xfa53, euc: 0x8ff4a8 },
    ibmkanji_entry { nec: 0xEEF9, sjis: 0xfa54, euc: 0xa2cc },
    ibmkanji_entry { nec: 0xEEFA, sjis: 0xfa55, euc: 0x8fa2c3 },
    ibmkanji_entry { nec: 0xEEFB, sjis: 0xfa56, euc: 0x8ff4a9 },
    ibmkanji_entry { nec: 0xEEFC, sjis: 0xfa57, euc: 0x8ff4aa },
    ibmkanji_entry { nec: 0x878A, sjis: 0xfa58, euc: 0x8ff4ab },
    ibmkanji_entry { nec: 0x8782, sjis: 0xfa59, euc: 0x8ff4ac },
    ibmkanji_entry { nec: 0x8784, sjis: 0xfa5a, euc: 0x8ff4ad },
    ibmkanji_entry { nec: 0x879A, sjis: 0xfa5b, euc: 0xa2e8 },
    ibmkanji_entry { nec: 0xED40, sjis: 0xfa5c, euc: 0x8fd4e3 },
    ibmkanji_entry { nec: 0xED41, sjis: 0xfa5d, euc: 0x8fdcdf },
    ibmkanji_entry { nec: 0xED42, sjis: 0xfa5e, euc: 0x8fe4e9 },
    ibmkanji_entry { nec: 0xED43, sjis: 0xfa5f, euc: 0x8fe3f8 },
    ibmkanji_entry { nec: 0xED44, sjis: 0xfa60, euc: 0x8fd9a1 },
    ibmkanji_entry { nec: 0xED45, sjis: 0xfa61, euc: 0x8fb1bb },
    ibmkanji_entry { nec: 0xED46, sjis: 0xfa62, euc: 0x8ff4ae },
    ibmkanji_entry { nec: 0xED47, sjis: 0xfa63, euc: 0x8fc2ad },
    ibmkanji_entry { nec: 0xED48, sjis: 0xfa64, euc: 0x8fc3fc },
    ibmkanji_entry { nec: 0xED49, sjis: 0xfa65, euc: 0x8fe4d0 },
    ibmkanji_entry { nec: 0xED4A, sjis: 0xfa66, euc: 0x8fc2bf },
    ibmkanji_entry { nec: 0xED4B, sjis: 0xfa67, euc: 0x8fbcf4 },
    ibmkanji_entry { nec: 0xED4C, sjis: 0xfa68, euc: 0x8fb0a9 },
    ibmkanji_entry { nec: 0xED4D, sjis: 0xfa69, euc: 0x8fb0c8 },
    ibmkanji_entry { nec: 0xED4E, sjis: 0xfa6a, euc: 0x8ff4af },
    ibmkanji_entry { nec: 0xED4F, sjis: 0xfa6b, euc: 0x8fb0d2 },
    ibmkanji_entry { nec: 0xED50, sjis: 0xfa6c, euc: 0x8fb0d4 },
    ibmkanji_entry { nec: 0xED51, sjis: 0xfa6d, euc: 0x8fb0e3 },
    ibmkanji_entry { nec: 0xED52, sjis: 0xfa6e, euc: 0x8fb0ee },
    ibmkanji_entry { nec: 0xED53, sjis: 0xfa6f, euc: 0x8fb1a7 },
    ibmkanji_entry { nec: 0xED54, sjis: 0xfa70, euc: 0x8fb1a3 },
    ibmkanji_entry { nec: 0xED55, sjis: 0xfa71, euc: 0x8fb1ac },
    ibmkanji_entry { nec: 0xED56, sjis: 0xfa72, euc: 0x8fb1a9 },
    ibmkanji_entry { nec: 0xED57, sjis: 0xfa73, euc: 0x8fb1be },
    ibmkanji_entry { nec: 0xED58, sjis: 0xfa74, euc: 0x8fb1df },
    ibmkanji_entry { nec: 0xED59, sjis: 0xfa75, euc: 0x8fb1d8 },
    ibmkanji_entry { nec: 0xED5A, sjis: 0xfa76, euc: 0x8fb1c8 },
    ibmkanji_entry { nec: 0xED5B, sjis: 0xfa77, euc: 0x8fb1d7 },
    ibmkanji_entry { nec: 0xED5C, sjis: 0xfa78, euc: 0x8fb1e3 },
    ibmkanji_entry { nec: 0xED5D, sjis: 0xfa79, euc: 0x8fb1f4 },
    ibmkanji_entry { nec: 0xED5E, sjis: 0xfa7a, euc: 0x8fb1e1 },
    ibmkanji_entry { nec: 0xED5F, sjis: 0xfa7b, euc: 0x8fb2a3 },
    ibmkanji_entry { nec: 0xED60, sjis: 0xfa7c, euc: 0x8ff4b0 },
    ibmkanji_entry { nec: 0xED61, sjis: 0xfa7d, euc: 0x8fb2bb },
    ibmkanji_entry { nec: 0xED62, sjis: 0xfa7e, euc: 0x8fb2e6 },
    ibmkanji_entry { nec: 0xED63, sjis: 0xfa80, euc: 0x8fb2ed },
    ibmkanji_entry { nec: 0xED64, sjis: 0xfa81, euc: 0x8fb2f5 },
    ibmkanji_entry { nec: 0xED65, sjis: 0xfa82, euc: 0x8fb2fc },
    ibmkanji_entry { nec: 0xED66, sjis: 0xfa83, euc: 0x8ff4b1 },
    ibmkanji_entry { nec: 0xED67, sjis: 0xfa84, euc: 0x8fb3b5 },
    ibmkanji_entry { nec: 0xED68, sjis: 0xfa85, euc: 0x8fb3d8 },
    ibmkanji_entry { nec: 0xED69, sjis: 0xfa86, euc: 0x8fb3db },
    ibmkanji_entry { nec: 0xED6A, sjis: 0xfa87, euc: 0x8fb3e5 },
    ibmkanji_entry { nec: 0xED6B, sjis: 0xfa88, euc: 0x8fb3ee },
    ibmkanji_entry { nec: 0xED6C, sjis: 0xfa89, euc: 0x8fb3fb },
    ibmkanji_entry { nec: 0xED6D, sjis: 0xfa8a, euc: 0x8ff4b2 },
    ibmkanji_entry { nec: 0xED6E, sjis: 0xfa8b, euc: 0x8ff4b3 },
    ibmkanji_entry { nec: 0xED6F, sjis: 0xfa8c, euc: 0x8fb4c0 },
    ibmkanji_entry { nec: 0xED70, sjis: 0xfa8d, euc: 0x8fb4c7 },
    ibmkanji_entry { nec: 0xED71, sjis: 0xfa8e, euc: 0x8fb4d0 },
    ibmkanji_entry { nec: 0xED72, sjis: 0xfa8f, euc: 0x8fb4de },
    ibmkanji_entry { nec: 0xED73, sjis: 0xfa90, euc: 0x8ff4b4 },
    ibmkanji_entry { nec: 0xED74, sjis: 0xfa91, euc: 0x8fb5aa },
    ibmkanji_entry { nec: 0xED75, sjis: 0xfa92, euc: 0x8ff4b5 },
    ibmkanji_entry { nec: 0xED76, sjis: 0xfa93, euc: 0x8fb5af },
    ibmkanji_entry { nec: 0xED77, sjis: 0xfa94, euc: 0x8fb5c4 },
    ibmkanji_entry { nec: 0xED78, sjis: 0xfa95, euc: 0x8fb5e8 },
    ibmkanji_entry { nec: 0xED79, sjis: 0xfa96, euc: 0x8ff4b6 },
    ibmkanji_entry { nec: 0xED7A, sjis: 0xfa97, euc: 0x8fb7c2 },
    ibmkanji_entry { nec: 0xED7B, sjis: 0xfa98, euc: 0x8fb7e4 },
    ibmkanji_entry { nec: 0xED7C, sjis: 0xfa99, euc: 0x8fb7e8 },
    ibmkanji_entry { nec: 0xED7D, sjis: 0xfa9a, euc: 0x8fb7e7 },
    ibmkanji_entry { nec: 0xED7E, sjis: 0xfa9b, euc: 0x8ff4b7 },
    ibmkanji_entry { nec: 0xED80, sjis: 0xfa9c, euc: 0x8ff4b8 },
    ibmkanji_entry { nec: 0xED81, sjis: 0xfa9d, euc: 0x8ff4b9 },
    ibmkanji_entry { nec: 0xED82, sjis: 0xfa9e, euc: 0x8fb8ce },
    ibmkanji_entry { nec: 0xED83, sjis: 0xfa9f, euc: 0x8fb8e1 },
    ibmkanji_entry { nec: 0xED84, sjis: 0xfaa0, euc: 0x8fb8f5 },
    ibmkanji_entry { nec: 0xED85, sjis: 0xfaa1, euc: 0x8fb8f7 },
    ibmkanji_entry { nec: 0xED86, sjis: 0xfaa2, euc: 0x8fb8f8 },
    ibmkanji_entry { nec: 0xED87, sjis: 0xfaa3, euc: 0x8fb8fc },
    ibmkanji_entry { nec: 0xED88, sjis: 0xfaa4, euc: 0x8fb9af },
    ibmkanji_entry { nec: 0xED89, sjis: 0xfaa5, euc: 0x8fb9b7 },
    ibmkanji_entry { nec: 0xED8A, sjis: 0xfaa6, euc: 0x8fbabe },
    ibmkanji_entry { nec: 0xED8B, sjis: 0xfaa7, euc: 0x8fbadb },
    ibmkanji_entry { nec: 0xED8C, sjis: 0xfaa8, euc: 0x8fcdaa },
    ibmkanji_entry { nec: 0xED8D, sjis: 0xfaa9, euc: 0x8fbae1 },
    ibmkanji_entry { nec: 0xED8E, sjis: 0xfaaa, euc: 0x8ff4ba },
    ibmkanji_entry { nec: 0xED8F, sjis: 0xfaab, euc: 0x8fbaeb },
    ibmkanji_entry { nec: 0xED90, sjis: 0xfaac, euc: 0x8fbbb3 },
    ibmkanji_entry { nec: 0xED91, sjis: 0xfaad, euc: 0x8fbbb8 },
    ibmkanji_entry { nec: 0xED92, sjis: 0xfaae, euc: 0x8ff4bb },
    ibmkanji_entry { nec: 0xED93, sjis: 0xfaaf, euc: 0x8fbbca },
    ibmkanji_entry { nec: 0xED94, sjis: 0xfab0, euc: 0x8ff4bc },
    ibmkanji_entry { nec: 0xED95, sjis: 0xfab1, euc: 0x8ff4bd },
    ibmkanji_entry { nec: 0xED96, sjis: 0xfab2, euc: 0x8fbbd0 },
    ibmkanji_entry { nec: 0xED97, sjis: 0xfab3, euc: 0x8fbbde },
    ibmkanji_entry { nec: 0xED98, sjis: 0xfab4, euc: 0x8fbbf4 },
    ibmkanji_entry { nec: 0xED99, sjis: 0xfab5, euc: 0x8fbbf5 },
    ibmkanji_entry { nec: 0xED9A, sjis: 0xfab6, euc: 0x8fbbf9 },
    ibmkanji_entry { nec: 0xED9B, sjis: 0xfab7, euc: 0x8fbce4 },
    ibmkanji_entry { nec: 0xED9C, sjis: 0xfab8, euc: 0x8fbced },
    ibmkanji_entry { nec: 0xED9D, sjis: 0xfab9, euc: 0x8fbcfe },
    ibmkanji_entry { nec: 0xED9E, sjis: 0xfaba, euc: 0x8ff4be },
    ibmkanji_entry { nec: 0xED9F, sjis: 0xfabb, euc: 0x8fbdc2 },
    ibmkanji_entry { nec: 0xEDA0, sjis: 0xfabc, euc: 0x8fbde7 },
    ibmkanji_entry { nec: 0xEDA1, sjis: 0xfabd, euc: 0x8ff4bf },
    ibmkanji_entry { nec: 0xEDA2, sjis: 0xfabe, euc: 0x8fbdf0 },
    ibmkanji_entry { nec: 0xEDA3, sjis: 0xfabf, euc: 0x8fbeb0 },
    ibmkanji_entry { nec: 0xEDA4, sjis: 0xfac0, euc: 0x8fbeac },
    ibmkanji_entry { nec: 0xEDA5, sjis: 0xfac1, euc: 0x8ff4c0 },
    ibmkanji_entry { nec: 0xEDA6, sjis: 0xfac2, euc: 0x8fbeb3 },
    ibmkanji_entry { nec: 0xEDA7, sjis: 0xfac3, euc: 0x8fbebd },
    ibmkanji_entry { nec: 0xEDA8, sjis: 0xfac4, euc: 0x8fbecd },
    ibmkanji_entry { nec: 0xEDA9, sjis: 0xfac5, euc: 0x8fbec9 },
    ibmkanji_entry { nec: 0xEDAA, sjis: 0xfac6, euc: 0x8fbee4 },
    ibmkanji_entry { nec: 0xEDAB, sjis: 0xfac7, euc: 0x8fbfa8 },
    ibmkanji_entry { nec: 0xEDAC, sjis: 0xfac8, euc: 0x8fbfc9 },
    ibmkanji_entry { nec: 0xEDAD, sjis: 0xfac9, euc: 0x8fc0c4 },
    ibmkanji_entry { nec: 0xEDAE, sjis: 0xfaca, euc: 0x8fc0e4 },
    ibmkanji_entry { nec: 0xEDAF, sjis: 0xfacb, euc: 0x8fc0f4 },
    ibmkanji_entry { nec: 0xEDB0, sjis: 0xfacc, euc: 0x8fc1a6 },
    ibmkanji_entry { nec: 0xEDB1, sjis: 0xfacd, euc: 0x8ff4c1 },
    ibmkanji_entry { nec: 0xEDB2, sjis: 0xface, euc: 0x8fc1f5 },
    ibmkanji_entry { nec: 0xEDB3, sjis: 0xfacf, euc: 0x8fc1fc },
    ibmkanji_entry { nec: 0xEDB4, sjis: 0xfad0, euc: 0x8ff4c2 },
    ibmkanji_entry { nec: 0xEDB5, sjis: 0xfad1, euc: 0x8fc1f8 },
    ibmkanji_entry { nec: 0xEDB6, sjis: 0xfad2, euc: 0x8fc2ab },
    ibmkanji_entry { nec: 0xEDB7, sjis: 0xfad3, euc: 0x8fc2a1 },
    ibmkanji_entry { nec: 0xEDB8, sjis: 0xfad4, euc: 0x8fc2a5 },
    ibmkanji_entry { nec: 0xEDB9, sjis: 0xfad5, euc: 0x8ff4c3 },
    ibmkanji_entry { nec: 0xEDBA, sjis: 0xfad6, euc: 0x8fc2b8 },
    ibmkanji_entry { nec: 0xEDBB, sjis: 0xfad7, euc: 0x8fc2ba },
    ibmkanji_entry { nec: 0xEDBC, sjis: 0xfad8, euc: 0x8ff4c4 },
    ibmkanji_entry { nec: 0xEDBD, sjis: 0xfad9, euc: 0x8fc2c4 },
    ibmkanji_entry { nec: 0xEDBE, sjis: 0xfada, euc: 0x8fc2d2 },
    ibmkanji_entry { nec: 0xEDBF, sjis: 0xfadb, euc: 0x8fc2d7 },
    ibmkanji_entry { nec: 0xEDC0, sjis: 0xfadc, euc: 0x8fc2db },
    ibmkanji_entry { nec: 0xEDC1, sjis: 0xfadd, euc: 0x8fc2de },
    ibmkanji_entry { nec: 0xEDC2, sjis: 0xfade, euc: 0x8fc2ed },
    ibmkanji_entry { nec: 0xEDC3, sjis: 0xfadf, euc: 0x8fc2f0 },
    ibmkanji_entry { nec: 0xEDC4, sjis: 0xfae0, euc: 0x8ff4c5 },
    ibmkanji_entry { nec: 0xEDC5, sjis: 0xfae1, euc: 0x8fc3a1 },
    ibmkanji_entry { nec: 0xEDC6, sjis: 0xfae2, euc: 0x8fc3b5 },
    ibmkanji_entry { nec: 0xEDC7, sjis: 0xfae3, euc: 0x8fc3c9 },
    ibmkanji_entry { nec: 0xEDC8, sjis: 0xfae4, euc: 0x8fc3b9 },
    ibmkanji_entry { nec: 0xEDC9, sjis: 0xfae5, euc: 0x8ff4c6 },
    ibmkanji_entry { nec: 0xEDCA, sjis: 0xfae6, euc: 0x8fc3d8 },
    ibmkanji_entry { nec: 0xEDCB, sjis: 0xfae7, euc: 0x8fc3fe },
    ibmkanji_entry { nec: 0xEDCC, sjis: 0xfae8, euc: 0x8ff4c7 },
    ibmkanji_entry { nec: 0xEDCD, sjis: 0xfae9, euc: 0x8fc4cc },
    ibmkanji_entry { nec: 0xEDCE, sjis: 0xfaea, euc: 0x8ff4c8 },
    ibmkanji_entry { nec: 0xEDCF, sjis: 0xfaeb, euc: 0x8fc4d9 },
    ibmkanji_entry { nec: 0xEDD0, sjis: 0xfaec, euc: 0x8fc4ea },
    ibmkanji_entry { nec: 0xEDD1, sjis: 0xfaed, euc: 0x8fc4fd },
    ibmkanji_entry { nec: 0xEDD2, sjis: 0xfaee, euc: 0x8ff4c9 },
    ibmkanji_entry { nec: 0xEDD3, sjis: 0xfaef, euc: 0x8fc5a7 },
    ibmkanji_entry { nec: 0xEDD4, sjis: 0xfaf0, euc: 0x8fc5b5 },
    ibmkanji_entry { nec: 0xEDD5, sjis: 0xfaf1, euc: 0x8fc5b6 },
    ibmkanji_entry { nec: 0xEDD6, sjis: 0xfaf2, euc: 0x8ff4ca },
    ibmkanji_entry { nec: 0xEDD7, sjis: 0xfaf3, euc: 0x8fc5d5 },
    ibmkanji_entry { nec: 0xEDD8, sjis: 0xfaf4, euc: 0x8fc6b8 },
    ibmkanji_entry { nec: 0xEDD9, sjis: 0xfaf5, euc: 0x8fc6d7 },
    ibmkanji_entry { nec: 0xEDDA, sjis: 0xfaf6, euc: 0x8fc6e0 },
    ibmkanji_entry { nec: 0xEDDB, sjis: 0xfaf7, euc: 0x8fc6ea },
    ibmkanji_entry { nec: 0xEDDC, sjis: 0xfaf8, euc: 0x8fc6e3 },
    ibmkanji_entry { nec: 0xEDDD, sjis: 0xfaf9, euc: 0x8fc7a1 },
    ibmkanji_entry { nec: 0xEDDE, sjis: 0xfafa, euc: 0x8fc7ab },
    ibmkanji_entry { nec: 0xEDDF, sjis: 0xfafb, euc: 0x8fc7c7 },
    ibmkanji_entry { nec: 0xEDE0, sjis: 0xfafc, euc: 0x8fc7c3 },
    ibmkanji_entry { nec: 0xEDE1, sjis: 0xfb40, euc: 0x8fc7cb },
    ibmkanji_entry { nec: 0xEDE2, sjis: 0xfb41, euc: 0x8fc7cf },
    ibmkanji_entry { nec: 0xEDE3, sjis: 0xfb42, euc: 0x8fc7d9 },
    ibmkanji_entry { nec: 0xEDE4, sjis: 0xfb43, euc: 0x8ff4cb },
    ibmkanji_entry { nec: 0xEDE5, sjis: 0xfb44, euc: 0x8ff4cc },
    ibmkanji_entry { nec: 0xEDE6, sjis: 0xfb45, euc: 0x8fc7e6 },
    ibmkanji_entry { nec: 0xEDE7, sjis: 0xfb46, euc: 0x8fc7ee },
    ibmkanji_entry { nec: 0xEDE8, sjis: 0xfb47, euc: 0x8fc7fc },
    ibmkanji_entry { nec: 0xEDE9, sjis: 0xfb48, euc: 0x8fc7eb },
    ibmkanji_entry { nec: 0xEDEA, sjis: 0xfb49, euc: 0x8fc7f0 },
    ibmkanji_entry { nec: 0xEDEB, sjis: 0xfb4a, euc: 0x8fc8b1 },
    ibmkanji_entry { nec: 0xEDEC, sjis: 0xfb4b, euc: 0x8fc8e5 },
    ibmkanji_entry { nec: 0xEDED, sjis: 0xfb4c, euc: 0x8fc8f8 },
    ibmkanji_entry { nec: 0xEDEE, sjis: 0xfb4d, euc: 0x8fc9a6 },
    ibmkanji_entry { nec: 0xEDEF, sjis: 0xfb4e, euc: 0x8fc9ab },
    ibmkanji_entry { nec: 0xEDF0, sjis: 0xfb4f, euc: 0x8fc9ad },
    ibmkanji_entry { nec: 0xEDF1, sjis: 0xfb50, euc: 0x8ff4cd },
    ibmkanji_entry { nec: 0xEDF2, sjis: 0xfb51, euc: 0x8fc9ca },
    ibmkanji_entry { nec: 0xEDF3, sjis: 0xfb52, euc: 0x8fc9d3 },
    ibmkanji_entry { nec: 0xEDF4, sjis: 0xfb53, euc: 0x8fc9e9 },
    ibmkanji_entry { nec: 0xEDF5, sjis: 0xfb54, euc: 0x8fc9e3 },
    ibmkanji_entry { nec: 0xEDF6, sjis: 0xfb55, euc: 0x8fc9fc },
    ibmkanji_entry { nec: 0xEDF7, sjis: 0xfb56, euc: 0x8fc9f4 },
    ibmkanji_entry { nec: 0xEDF8, sjis: 0xfb57, euc: 0x8fc9f5 },
    ibmkanji_entry { nec: 0xEDF9, sjis: 0xfb58, euc: 0x8ff4ce },
    ibmkanji_entry { nec: 0xEDFA, sjis: 0xfb59, euc: 0x8fcab3 },
    ibmkanji_entry { nec: 0xEDFB, sjis: 0xfb5a, euc: 0x8fcabd },
    ibmkanji_entry { nec: 0xEDFC, sjis: 0xfb5b, euc: 0x8fcaef },
    ibmkanji_entry { nec: 0xEE40, sjis: 0xfb5c, euc: 0x8fcaf1 },
    ibmkanji_entry { nec: 0xEE41, sjis: 0xfb5d, euc: 0x8fcbae },
    ibmkanji_entry { nec: 0xEE42, sjis: 0xfb5e, euc: 0x8ff4cf },
    ibmkanji_entry { nec: 0xEE43, sjis: 0xfb5f, euc: 0x8fcbca },
    ibmkanji_entry { nec: 0xEE44, sjis: 0xfb60, euc: 0x8fcbe6 },
    ibmkanji_entry { nec: 0xEE45, sjis: 0xfb61, euc: 0x8fcbea },
    ibmkanji_entry { nec: 0xEE46, sjis: 0xfb62, euc: 0x8fcbf0 },
    ibmkanji_entry { nec: 0xEE47, sjis: 0xfb63, euc: 0x8fcbf4 },
    ibmkanji_entry { nec: 0xEE48, sjis: 0xfb64, euc: 0x8fcbee },
    ibmkanji_entry { nec: 0xEE49, sjis: 0xfb65, euc: 0x8fcca5 },
    ibmkanji_entry { nec: 0xEE4A, sjis: 0xfb66, euc: 0x8fcbf9 },
    ibmkanji_entry { nec: 0xEE4B, sjis: 0xfb67, euc: 0x8fccab },
    ibmkanji_entry { nec: 0xEE4C, sjis: 0xfb68, euc: 0x8fccae },
    ibmkanji_entry { nec: 0xEE4D, sjis: 0xfb69, euc: 0x8fccad },
    ibmkanji_entry { nec: 0xEE4E, sjis: 0xfb6a, euc: 0x8fccb2 },
    ibmkanji_entry { nec: 0xEE4F, sjis: 0xfb6b, euc: 0x8fccc2 },
    ibmkanji_entry { nec: 0xEE50, sjis: 0xfb6c, euc: 0x8fccd0 },
    ibmkanji_entry { nec: 0xEE51, sjis: 0xfb6d, euc: 0x8fccd9 },
    ibmkanji_entry { nec: 0xEE52, sjis: 0xfb6e, euc: 0x8ff4d0 },
    ibmkanji_entry { nec: 0xEE53, sjis: 0xfb6f, euc: 0x8fcdbb },
    ibmkanji_entry { nec: 0xEE54, sjis: 0xfb70, euc: 0x8ff4d1 },
    ibmkanji_entry { nec: 0xEE55, sjis: 0xfb71, euc: 0x8fcebb },
    ibmkanji_entry { nec: 0xEE56, sjis: 0xfb72, euc: 0x8ff4d2 },
    ibmkanji_entry { nec: 0xEE57, sjis: 0xfb73, euc: 0x8fceba },
    ibmkanji_entry { nec: 0xEE58, sjis: 0xfb74, euc: 0x8fcec3 },
    ibmkanji_entry { nec: 0xEE59, sjis: 0xfb75, euc: 0x8ff4d3 },
    ibmkanji_entry { nec: 0xEE5A, sjis: 0xfb76, euc: 0x8fcef2 },
    ibmkanji_entry { nec: 0xEE5B, sjis: 0xfb77, euc: 0x8fb3dd },
    ibmkanji_entry { nec: 0xEE5C, sjis: 0xfb78, euc: 0x8fcfd5 },
    ibmkanji_entry { nec: 0xEE5D, sjis: 0xfb79, euc: 0x8fcfe2 },
    ibmkanji_entry { nec: 0xEE5E, sjis: 0xfb7a, euc: 0x8fcfe9 },
    ibmkanji_entry { nec: 0xEE5F, sjis: 0xfb7b, euc: 0x8fcfed },
    ibmkanji_entry { nec: 0xEE60, sjis: 0xfb7c, euc: 0x8ff4d4 },
    ibmkanji_entry { nec: 0xEE61, sjis: 0xfb7d, euc: 0x8ff4d5 },
    ibmkanji_entry { nec: 0xEE62, sjis: 0xfb7e, euc: 0x8ff4d6 },
    ibmkanji_entry { nec: 0xEE63, sjis: 0xfb80, euc: 0x8ff4d7 },
    ibmkanji_entry { nec: 0xEE64, sjis: 0xfb81, euc: 0x8fd0e5 },
    ibmkanji_entry { nec: 0xEE65, sjis: 0xfb82, euc: 0x8ff4d8 },
    ibmkanji_entry { nec: 0xEE66, sjis: 0xfb83, euc: 0x8fd0e9 },
    ibmkanji_entry { nec: 0xEE67, sjis: 0xfb84, euc: 0x8fd1e8 },
    ibmkanji_entry { nec: 0xEE68, sjis: 0xfb85, euc: 0x8ff4d9 },
    ibmkanji_entry { nec: 0xEE69, sjis: 0xfb86, euc: 0x8ff4da },
    ibmkanji_entry { nec: 0xEE6A, sjis: 0xfb87, euc: 0x8fd1ec },
    ibmkanji_entry { nec: 0xEE6B, sjis: 0xfb88, euc: 0x8fd2bb },
    ibmkanji_entry { nec: 0xEE6C, sjis: 0xfb89, euc: 0x8ff4db },
    ibmkanji_entry { nec: 0xEE6D, sjis: 0xfb8a, euc: 0x8fd3e1 },
    ibmkanji_entry { nec: 0xEE6E, sjis: 0xfb8b, euc: 0x8fd3e8 },
    ibmkanji_entry { nec: 0xEE6F, sjis: 0xfb8c, euc: 0x8fd4a7 },
    ibmkanji_entry { nec: 0xEE70, sjis: 0xfb8d, euc: 0x8ff4dc },
    ibmkanji_entry { nec: 0xEE71, sjis: 0xfb8e, euc: 0x8ff4dd },
    ibmkanji_entry { nec: 0xEE72, sjis: 0xfb8f, euc: 0x8fd4d4 },
    ibmkanji_entry { nec: 0xEE73, sjis: 0xfb90, euc: 0x8fd4f2 },
    ibmkanji_entry { nec: 0xEE74, sjis: 0xfb91, euc: 0x8fd5ae },
    ibmkanji_entry { nec: 0xEE75, sjis: 0xfb92, euc: 0x8ff4de },
    ibmkanji_entry { nec: 0xEE76, sjis: 0xfb93, euc: 0x8fd7de },
    ibmkanji_entry { nec: 0xEE77, sjis: 0xfb94, euc: 0x8ff4df },
    ibmkanji_entry { nec: 0xEE78, sjis: 0xfb95, euc: 0x8fd8a2 },
    ibmkanji_entry { nec: 0xEE79, sjis: 0xfb96, euc: 0x8fd8b7 },
    ibmkanji_entry { nec: 0xEE7A, sjis: 0xfb97, euc: 0x8fd8c1 },
    ibmkanji_entry { nec: 0xEE7B, sjis: 0xfb98, euc: 0x8fd8d1 },
    ibmkanji_entry { nec: 0xEE7C, sjis: 0xfb99, euc: 0x8fd8f4 },
    ibmkanji_entry { nec: 0xEE7D, sjis: 0xfb9a, euc: 0x8fd9c6 },
    ibmkanji_entry { nec: 0xEE7E, sjis: 0xfb9b, euc: 0x8fd9c8 },
    ibmkanji_entry { nec: 0xEE80, sjis: 0xfb9c, euc: 0x8fd9d1 },
    ibmkanji_entry { nec: 0xEE81, sjis: 0xfb9d, euc: 0x8ff4e0 },
    ibmkanji_entry { nec: 0xEE82, sjis: 0xfb9e, euc: 0x8ff4e1 },
    ibmkanji_entry { nec: 0xEE83, sjis: 0xfb9f, euc: 0x8ff4e2 },
    ibmkanji_entry { nec: 0xEE84, sjis: 0xfba0, euc: 0x8ff4e3 },
    ibmkanji_entry { nec: 0xEE85, sjis: 0xfba1, euc: 0x8ff4e4 },
    ibmkanji_entry { nec: 0xEE86, sjis: 0xfba2, euc: 0x8fdcd3 },
    ibmkanji_entry { nec: 0xEE87, sjis: 0xfba3, euc: 0x8fddc8 },
    ibmkanji_entry { nec: 0xEE88, sjis: 0xfba4, euc: 0x8fddd4 },
    ibmkanji_entry { nec: 0xEE89, sjis: 0xfba5, euc: 0x8fddea },
    ibmkanji_entry { nec: 0xEE8A, sjis: 0xfba6, euc: 0x8fddfa },
    ibmkanji_entry { nec: 0xEE8B, sjis: 0xfba7, euc: 0x8fdea4 },
    ibmkanji_entry { nec: 0xEE8C, sjis: 0xfba8, euc: 0x8fdeb0 },
    ibmkanji_entry { nec: 0xEE8D, sjis: 0xfba9, euc: 0x8ff4e5 },
    ibmkanji_entry { nec: 0xEE8E, sjis: 0xfbaa, euc: 0x8fdeb5 },
    ibmkanji_entry { nec: 0xEE8F, sjis: 0xfbab, euc: 0x8fdecb },
    ibmkanji_entry { nec: 0xEE90, sjis: 0xfbac, euc: 0x8ff4e6 },
    ibmkanji_entry { nec: 0xEE91, sjis: 0xfbad, euc: 0x8fdfb9 },
    ibmkanji_entry { nec: 0xEE92, sjis: 0xfbae, euc: 0x8ff4e7 },
    ibmkanji_entry { nec: 0xEE93, sjis: 0xfbaf, euc: 0x8fdfc3 },
    ibmkanji_entry { nec: 0xEE94, sjis: 0xfbb0, euc: 0x8ff4e8 },
    ibmkanji_entry { nec: 0xEE95, sjis: 0xfbb1, euc: 0x8ff4e9 },
    ibmkanji_entry { nec: 0xEE96, sjis: 0xfbb2, euc: 0x8fe0d9 },
    ibmkanji_entry { nec: 0xEE97, sjis: 0xfbb3, euc: 0x8ff4ea },
    ibmkanji_entry { nec: 0xEE98, sjis: 0xfbb4, euc: 0x8ff4eb },
    ibmkanji_entry { nec: 0xEE99, sjis: 0xfbb5, euc: 0x8fe1e2 },
    ibmkanji_entry { nec: 0xEE9A, sjis: 0xfbb6, euc: 0x8ff4ec },
    ibmkanji_entry { nec: 0xEE9B, sjis: 0xfbb7, euc: 0x8ff4ed },
    ibmkanji_entry { nec: 0xEE9C, sjis: 0xfbb8, euc: 0x8ff4ee },
    ibmkanji_entry { nec: 0xEE9D, sjis: 0xfbb9, euc: 0x8fe2c7 },
    ibmkanji_entry { nec: 0xEE9E, sjis: 0xfbba, euc: 0x8fe3a8 },
    ibmkanji_entry { nec: 0xEE9F, sjis: 0xfbbb, euc: 0x8fe3a6 },
    ibmkanji_entry { nec: 0xEEA0, sjis: 0xfbbc, euc: 0x8fe3a9 },
    ibmkanji_entry { nec: 0xEEA1, sjis: 0xfbbd, euc: 0x8fe3af },
    ibmkanji_entry { nec: 0xEEA2, sjis: 0xfbbe, euc: 0x8fe3b0 },
    ibmkanji_entry { nec: 0xEEA3, sjis: 0xfbbf, euc: 0x8fe3aa },
    ibmkanji_entry { nec: 0xEEA4, sjis: 0xfbc0, euc: 0x8fe3ab },
    ibmkanji_entry { nec: 0xEEA5, sjis: 0xfbc1, euc: 0x8fe3bc },
    ibmkanji_entry { nec: 0xEEA6, sjis: 0xfbc2, euc: 0x8fe3c1 },
    ibmkanji_entry { nec: 0xEEA7, sjis: 0xfbc3, euc: 0x8fe3bf },
    ibmkanji_entry { nec: 0xEEA8, sjis: 0xfbc4, euc: 0x8fe3d5 },
    ibmkanji_entry { nec: 0xEEA9, sjis: 0xfbc5, euc: 0x8fe3d8 },
    ibmkanji_entry { nec: 0xEEAA, sjis: 0xfbc6, euc: 0x8fe3d6 },
    ibmkanji_entry { nec: 0xEEAB, sjis: 0xfbc7, euc: 0x8fe3df },
    ibmkanji_entry { nec: 0xEEAC, sjis: 0xfbc8, euc: 0x8fe3e3 },
    ibmkanji_entry { nec: 0xEEAD, sjis: 0xfbc9, euc: 0x8fe3e1 },
    ibmkanji_entry { nec: 0xEEAE, sjis: 0xfbca, euc: 0x8fe3d4 },
    ibmkanji_entry { nec: 0xEEAF, sjis: 0xfbcb, euc: 0x8fe3e9 },
    ibmkanji_entry { nec: 0xEEB0, sjis: 0xfbcc, euc: 0x8fe4a6 },
    ibmkanji_entry { nec: 0xEEB1, sjis: 0xfbcd, euc: 0x8fe3f1 },
    ibmkanji_entry { nec: 0xEEB2, sjis: 0xfbce, euc: 0x8fe3f2 },
    ibmkanji_entry { nec: 0xEEB3, sjis: 0xfbcf, euc: 0x8fe4cb },
    ibmkanji_entry { nec: 0xEEB4, sjis: 0xfbd0, euc: 0x8fe4c1 },
    ibmkanji_entry { nec: 0xEEB5, sjis: 0xfbd1, euc: 0x8fe4c3 },
    ibmkanji_entry { nec: 0xEEB6, sjis: 0xfbd2, euc: 0x8fe4be },
    ibmkanji_entry { nec: 0xEEB7, sjis: 0xfbd3, euc: 0x8ff4ef },
    ibmkanji_entry { nec: 0xEEB8, sjis: 0xfbd4, euc: 0x8fe4c0 },
    ibmkanji_entry { nec: 0xEEB9, sjis: 0xfbd5, euc: 0x8fe4c7 },
    ibmkanji_entry { nec: 0xEEBA, sjis: 0xfbd6, euc: 0x8fe4bf },
    ibmkanji_entry { nec: 0xEEBB, sjis: 0xfbd7, euc: 0x8fe4e0 },
    ibmkanji_entry { nec: 0xEEBC, sjis: 0xfbd8, euc: 0x8fe4de },
    ibmkanji_entry { nec: 0xEEBD, sjis: 0xfbd9, euc: 0x8fe4d1 },
    ibmkanji_entry { nec: 0xEEBE, sjis: 0xfbda, euc: 0x8ff4f0 },
    ibmkanji_entry { nec: 0xEEBF, sjis: 0xfbdb, euc: 0x8fe4dc },
    ibmkanji_entry { nec: 0xEEC0, sjis: 0xfbdc, euc: 0x8fe4d2 },
    ibmkanji_entry { nec: 0xEEC1, sjis: 0xfbdd, euc: 0x8fe4db },
    ibmkanji_entry { nec: 0xEEC2, sjis: 0xfbde, euc: 0x8fe4d4 },
    ibmkanji_entry { nec: 0xEEC3, sjis: 0xfbdf, euc: 0x8fe4fa },
    ibmkanji_entry { nec: 0xEEC4, sjis: 0xfbe0, euc: 0x8fe4ef },
    ibmkanji_entry { nec: 0xEEC5, sjis: 0xfbe1, euc: 0x8fe5b3 },
    ibmkanji_entry { nec: 0xEEC6, sjis: 0xfbe2, euc: 0x8fe5bf },
    ibmkanji_entry { nec: 0xEEC7, sjis: 0xfbe3, euc: 0x8fe5c9 },
    ibmkanji_entry { nec: 0xEEC8, sjis: 0xfbe4, euc: 0x8fe5d0 },
    ibmkanji_entry { nec: 0xEEC9, sjis: 0xfbe5, euc: 0x8fe5e2 },
    ibmkanji_entry { nec: 0xEECA, sjis: 0xfbe6, euc: 0x8fe5ea },
    ibmkanji_entry { nec: 0xEECB, sjis: 0xfbe7, euc: 0x8fe5eb },
    ibmkanji_entry { nec: 0xEECC, sjis: 0xfbe8, euc: 0x8ff4f1 },
    ibmkanji_entry { nec: 0xEECD, sjis: 0xfbe9, euc: 0x8ff4f2 },
    ibmkanji_entry { nec: 0xEECE, sjis: 0xfbea, euc: 0x8ff4f3 },
    ibmkanji_entry { nec: 0xEECF, sjis: 0xfbeb, euc: 0x8fe6e8 },
    ibmkanji_entry { nec: 0xEED0, sjis: 0xfbec, euc: 0x8fe6ef },
    ibmkanji_entry { nec: 0xEED1, sjis: 0xfbed, euc: 0x8fe7ac },
    ibmkanji_entry { nec: 0xEED2, sjis: 0xfbee, euc: 0x8ff4f4 },
    ibmkanji_entry { nec: 0xEED3, sjis: 0xfbef, euc: 0x8fe7ae },
    ibmkanji_entry { nec: 0xEED4, sjis: 0xfbf0, euc: 0x8ff4f5 },
    ibmkanji_entry { nec: 0xEED5, sjis: 0xfbf1, euc: 0x8fe7b1 },
    ibmkanji_entry { nec: 0xEED6, sjis: 0xfbf2, euc: 0x8ff4f6 },
    ibmkanji_entry { nec: 0xEED7, sjis: 0xfbf3, euc: 0x8fe7b2 },
    ibmkanji_entry { nec: 0xEED8, sjis: 0xfbf4, euc: 0x8fe8b1 },
    ibmkanji_entry { nec: 0xEED9, sjis: 0xfbf5, euc: 0x8fe8b6 },
    ibmkanji_entry { nec: 0xEEDA, sjis: 0xfbf6, euc: 0x8ff4f7 },
    ibmkanji_entry { nec: 0xEEDB, sjis: 0xfbf7, euc: 0x8ff4f8 },
    ibmkanji_entry { nec: 0xEEDC, sjis: 0xfbf8, euc: 0x8fe8dd },
    ibmkanji_entry { nec: 0xEEDD, sjis: 0xfbf9, euc: 0x8ff4f9 },
    ibmkanji_entry { nec: 0xEEDE, sjis: 0xfbfa, euc: 0x8ff4fa },
    ibmkanji_entry { nec: 0xEEDF, sjis: 0xfbfb, euc: 0x8fe9d1 },
    ibmkanji_entry { nec: 0xEEE0, sjis: 0xfbfc, euc: 0x8ff4fb },
    ibmkanji_entry { nec: 0xEEE1, sjis: 0xfc40, euc: 0x8fe9ed },
    ibmkanji_entry { nec: 0xEEE2, sjis: 0xfc41, euc: 0x8feacd },
    ibmkanji_entry { nec: 0xEEE3, sjis: 0xfc42, euc: 0x8ff4fc },
    ibmkanji_entry { nec: 0xEEE4, sjis: 0xfc43, euc: 0x8feadb },
    ibmkanji_entry { nec: 0xEEE5, sjis: 0xfc44, euc: 0x8feae6 },
    ibmkanji_entry { nec: 0xEEE6, sjis: 0xfc45, euc: 0x8feaea },
    ibmkanji_entry { nec: 0xEEE7, sjis: 0xfc46, euc: 0x8feba5 },
    ibmkanji_entry { nec: 0xEEE8, sjis: 0xfc47, euc: 0x8febfb },
    ibmkanji_entry { nec: 0xEEE9, sjis: 0xfc48, euc: 0x8febfa },
    ibmkanji_entry { nec: 0xEEEA, sjis: 0xfc49, euc: 0x8ff4fd },
    ibmkanji_entry { nec: 0xEEEB, sjis: 0xfc4a, euc: 0x8fecd6 },
    ibmkanji_entry { nec: 0xEEEC, sjis: 0xfc4b, euc: 0x8ff4fe },
    ibmkanji_entry { nec: 0xffff, sjis: 0xffff, euc: 0xffff }, /* Stop code */
];

PG_MODULE_MAGIC_EXT!(
    .name = c"euc_jp_and_sjis",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(euc_jp_to_sjis);
PG_FUNCTION_INFO_V1!(sjis_to_euc_jp);

/* ----------
 * conv_proc(
 *		INTEGER,	-- source encoding id
 *		INTEGER,	-- destination encoding id
 *		CSTRING,	-- source string (null terminated C string)
 *		CSTRING,	-- destination string (null terminated C string)
 *		INTEGER,	-- source string length
 *		BOOL		-- if true, don't throw an error if conversion fails
 * ) returns INTEGER;
 *
 * Returns the number of bytes successfully converted.
 * ----------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn euc_jp_to_sjis(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_EUC_JP as c_int, PG_SJIS as c_int);

    converted = euc_jp2sjis(src, dest, len, noError);

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sjis_to_euc_jp(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_SJIS as c_int, PG_EUC_JP as c_int);

    converted = sjis2euc_jp(src, dest, len, noError);

    return Int32GetDatum(converted);
}

/*
 * The two functions below compute in int, on bytes of the input and on the
 * codes of ibmkanji[] (at most 0x8ffefe), so no operation can overflow;
 * each int stored through p is converted to unsigned char, as the C
 * assignment does.  ibmkanji[] is read through a pointer, as in C: the
 * loops end at its stop code.
 */

/*
 * EUC_JP -> SJIS
 */
unsafe fn euc_jp2sjis(
    mut euc: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = euc;
    let mut c1: c_int;
    let mut c2: c_int;
    let mut k: c_int;
    let mut l: c_int;

    while len > 0 {
        c1 = *euc as c_int;
        if IS_HIGHBIT_SET(c1 as c_char) == 0 {
            /* ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_EUC_JP as c_int, euc as *const c_char, len);
            }
            *p = c1 as c_uchar;
            p = p.add(1);
            euc = euc.add(1);
            len -= 1;
            continue;
        }
        l = pg_encoding_verifymbchar(PG_EUC_JP as c_int, euc as *const c_char, len);
        if l < 0 {
            if noError {
                break;
            }
            report_invalid_encoding(PG_EUC_JP as c_int, euc as *const c_char, len);
        }
        if c1 == SS2 {
            /* hankaku kana? */
            *p = *euc.add(1);
            p = p.add(1);
        } else if c1 == SS3 {
            /* JIS X0212 kanji? */
            c1 = *euc.add(1) as c_int;
            c2 = *euc.add(2) as c_int;
            k = c1 << 8 | c2;
            if k >= 0xf5a1 {
                /* UDC2 */
                c1 -= 0x54;
                *p = (((c1 - 0xa1) >> 1) + (if c1 < 0xdf { 0x81 } else { 0xc1 }) + 0x74) as c_uchar;
                p = p.add(1);
                *p = (c2
                    - (if (c1 & 1) != 0 {
                        if c2 < 0xe0 { 0x61 } else { 0x60 }
                    } else {
                        2
                    })) as c_uchar;
                p = p.add(1);
            } else {
                let mut i: c_int;
                let mut k2: c_int;

                /* IBM kanji */
                i = 0;
                loop {
                    k2 = (*ibmkanji.as_ptr().offset(i as isize)).euc & 0xffff;
                    if k2 == 0xffff {
                        *p = (PGSJISALTCODE >> 8) as c_uchar;
                        p = p.add(1);
                        *p = (PGSJISALTCODE & 0xff) as c_uchar;
                        p = p.add(1);
                        break;
                    }
                    if k2 == k {
                        k = (*ibmkanji.as_ptr().offset(i as isize)).sjis as c_int;
                        *p = (k >> 8) as c_uchar;
                        p = p.add(1);
                        *p = (k & 0xff) as c_uchar;
                        p = p.add(1);
                        break;
                    }
                    i += 1;
                }
            }
        } else {
            /* JIS X0208 kanji? */
            c2 = *euc.add(1) as c_int;
            k = (c1 << 8) | (c2 & 0xff);
            if k >= 0xf5a1 {
                /* UDC1 */
                c1 -= 0x54;
                *p = (((c1 - 0xa1) >> 1) + (if c1 < 0xdf { 0x81 } else { 0xc1 }) + 0x6f) as c_uchar;
                p = p.add(1);
            } else {
                *p = (((c1 - 0xa1) >> 1) + (if c1 < 0xdf { 0x81 } else { 0xc1 })) as c_uchar;
                p = p.add(1);
            }
            *p = (c2
                - (if (c1 & 1) != 0 {
                    if c2 < 0xe0 { 0x61 } else { 0x60 }
                } else {
                    2
                })) as c_uchar;
            p = p.add(1);
        }
        euc = euc.offset(l as isize);
        len -= l;
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    euc.offset_from(start) as c_int
}

/*
 * SJIS ---> EUC_JP
 */
unsafe fn sjis2euc_jp(
    mut sjis: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = sjis;
    let mut c1: c_int;
    let mut c2: c_int;
    let mut i: c_int;
    let mut k: c_int;
    let mut k2: c_int;
    let mut l: c_int;

    while len > 0 {
        c1 = *sjis as c_int;
        if IS_HIGHBIT_SET(c1 as c_char) == 0 {
            /* ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_SJIS as c_int, sjis as *const c_char, len);
            }
            *p = c1 as c_uchar;
            p = p.add(1);
            sjis = sjis.add(1);
            len -= 1;
            continue;
        }
        l = pg_encoding_verifymbchar(PG_SJIS as c_int, sjis as *const c_char, len);
        if l < 0 {
            if noError {
                break;
            }
            report_invalid_encoding(PG_SJIS as c_int, sjis as *const c_char, len);
        }
        if c1 >= 0xa1 && c1 <= 0xdf {
            /* JIS X0201 (1 byte kana) */
            *p = SS2 as c_uchar;
            p = p.add(1);
            *p = c1 as c_uchar;
            p = p.add(1);
        } else {
            /*
             * JIS X0208, X0212, user defined extended characters
             */
            c2 = *sjis.add(1) as c_int;
            k = (c1 << 8) + c2;
            if k >= 0xed40 && k < 0xf040 {
                /* NEC selection IBM kanji */
                i = 0;
                loop {
                    k2 = (*ibmkanji.as_ptr().offset(i as isize)).nec as c_int;
                    if k2 == 0xffff {
                        break;
                    }
                    if k2 == k {
                        k = (*ibmkanji.as_ptr().offset(i as isize)).sjis as c_int;
                        c1 = (k >> 8) & 0xff;
                        c2 = k & 0xff;
                    }
                    i += 1;
                }
            }

            if k < 0xeb3f {
                /* JIS X0208 */
                *p = (((c1 & 0x3f) << 1) + 0x9f + (c2 > 0x9e) as c_int) as c_uchar;
                p = p.add(1);
                *p = (c2 + (if c2 > 0x9e { 2 } else { 0x60 }) + (c2 < 0x80) as c_int) as c_uchar;
                p = p.add(1);
            } else if (k >= 0xeb40 && k < 0xf040) || (k >= 0xfc4c && k <= 0xfcfc) {
                /* NEC selection IBM kanji - Other undecided justice */
                *p = (PGEUCALTCODE >> 8) as c_uchar;
                p = p.add(1);
                *p = (PGEUCALTCODE & 0xff) as c_uchar;
                p = p.add(1);
            } else if k >= 0xf040 && k < 0xf540 {
                /*
                 * UDC1 mapping to X0208 85 ku - 94 ku JIS code 0x7521 -
                 * 0x7e7e EUC 0xf5a1 - 0xfefe
                 */
                c1 -= 0x6f;
                *p = (((c1 & 0x3f) << 1) + 0xf3 + (c2 > 0x9e) as c_int) as c_uchar;
                p = p.add(1);
                *p = (c2 + (if c2 > 0x9e { 2 } else { 0x60 }) + (c2 < 0x80) as c_int) as c_uchar;
                p = p.add(1);
            } else if k >= 0xf540 && k < 0xfa40 {
                /*
                 * UDC2 mapping to X0212 85 ku - 94 ku JIS code 0x7521 -
                 * 0x7e7e EUC 0x8ff5a1 - 0x8ffefe
                 */
                *p = SS3 as c_uchar;
                p = p.add(1);
                c1 -= 0x74;
                *p = (((c1 & 0x3f) << 1) + 0xf3 + (c2 > 0x9e) as c_int) as c_uchar;
                p = p.add(1);
                *p = (c2 + (if c2 > 0x9e { 2 } else { 0x60 }) + (c2 < 0x80) as c_int) as c_uchar;
                p = p.add(1);
            } else if k >= 0xfa40 {
                /*
                 * mapping IBM kanji to X0208 and X0212
                 *
                 */
                i = 0;
                loop {
                    k2 = (*ibmkanji.as_ptr().offset(i as isize)).sjis as c_int;
                    if k2 == 0xffff {
                        break;
                    }
                    if k2 == k {
                        k = (*ibmkanji.as_ptr().offset(i as isize)).euc;
                        if k >= 0x8f0000 {
                            *p = SS3 as c_uchar;
                            p = p.add(1);
                            *p = (0x80 | ((k & 0xff00) >> 8)) as c_uchar;
                            p = p.add(1);
                            *p = (0x80 | (k & 0xff)) as c_uchar;
                            p = p.add(1);
                        } else {
                            *p = (0x80 | (k >> 8)) as c_uchar;
                            p = p.add(1);
                            *p = (0x80 | (k & 0xff)) as c_uchar;
                            p = p.add(1);
                        }
                    }
                    i += 1;
                }
            }
        }
        sjis = sjis.offset(l as isize);
        len -= l;
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    sjis.offset_from(start) as c_int
}
