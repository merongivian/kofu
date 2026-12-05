# Licence

The overlay (this folder) is licensed under the GNU Affero General Public
License v3.0 or later (see LICENSE): its bundle (`npm run build:overlay`)
includes code from [asbplayer](https://github.com/killergerbah/asbplayer)
(AGPL-3.0), which reads streaming services' subtitle tracks. asbplayer is a
git submodule at `desktop/vendor/asbplayer`, pinned to a release; after
cloning Kotoba run `git submodule update --init`.
