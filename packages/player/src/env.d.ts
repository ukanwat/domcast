/** Build constant: true in the live bundles (player-live.min.js, live.js, media.min.js), false
 *  in the file player, which then has no live-only code (see scripts/build.mjs). */
declare const __LIVE__: boolean;
