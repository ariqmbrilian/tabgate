# Third-party code in web/vendor

| File | Project | Version | License | Source |
|---|---|---|---|---|
| iron-remote-desktop.js, iron-remote-desktop-rdp.js | IronRDP web client (Devolutions) | npm @devolutions/iron-remote-desktop(-rdp) | MIT / Apache-2.0 (IRONRDP-LICENSE-MIT) | https://github.com/Devolutions/IronRDP |
| xterm.mjs, xterm.css, addon-fit.mjs, addon-web-links.mjs | xterm.js | @xterm/xterm 6.0.0 | MIT (XTERM-LICENSE) | https://github.com/xtermjs/xterm.js |
| novnc-rfb.mjs | noVNC core (`core/rfb.js` and its imports, unmodified, bundled and minified with esbuild) | @novnc/novnc 1.7.0 | MPL-2.0, see NOVNC-LICENSE.txt | https://github.com/novnc/noVNC/tree/v1.7.0 |

noVNC is distributed under the Mozilla Public License 2.0. Its source code, unmodified, is available at
https://github.com/novnc/noVNC (tag v1.7.0) and from the npm package `@novnc/novnc@1.7.0`.
To rebuild the bundle: `npx esbuild node_modules/@novnc/novnc/core/rfb.js --bundle --format=esm --target=chrome110 --minify --legal-comments=inline --outfile=web/vendor/novnc-rfb.mjs`
