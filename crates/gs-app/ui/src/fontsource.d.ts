// @fontsource/jetbrains-mono ships "index.d.css.ts" for its root entry only.
// Its subpath exports are declared as
//   "./*.css": { "sass": "./*.css", "default": "./*.css" }
// with no "types" condition, so TypeScript under moduleResolution "bundler"
// resolves `@fontsource/jetbrains-mono/400.css` through the exports map and
// finds no type declaration. Vite handles these imports at build time; this
// file only tells the type checker they are valid side-effect modules.
//
// Declared one specifier at a time on purpose: a typo'd path or a weight that
// does not exist still fails to typecheck, so this does not hide mistakes.

declare module "@fontsource/jetbrains-mono/400.css";
declare module "@fontsource/jetbrains-mono/700.css";
