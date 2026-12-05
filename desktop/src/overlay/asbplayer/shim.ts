// asbplayer's site scripts are WXT "unlisted scripts": their module's default
// export is `defineUnlistedScript(main)`, a global WXT provides. Outside WXT,
// make it hand `main` back so Kotoba can run it when it wants.
// Must be imported before any asbplayer script.

(globalThis as { defineUnlistedScript?: (main: () => void) => () => void }).defineUnlistedScript = (main) => main;

export {};
