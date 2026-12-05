// asbplayer's site scripts, from the git submodule desktop/vendor/asbplayer
// (mapped in vite.overlay.config.ts). Typed here instead of type-checking
// asbplayer's own sources with Kotoba's settings.

/** Installs the Netflix script's page-event handlers when called. */
declare module "@asbplayer/netflix-page" {
  const main: () => void;
  export default main;
}
