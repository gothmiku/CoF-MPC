/// <reference types="vite/client" />

// Pulls in Vite's ambient declarations, which is where `declare module '*.css'`
// comes from (vite/client.d.ts). Without this reference, `import "./app.css"`
// fails with "Cannot find module or type declarations for side-effect import"
// because tsconfig.json sets `"types": ["svelte"]`, and that option disables
// automatic @types inclusion, so vite/client would otherwise never be loaded.
//
// The font imports are NOT covered here: @fontsource/jetbrains-mono has no
// `types` condition on its "./*.css" subpath exports, so moduleResolution
// "bundler" resolves them through the exports map and finds no declaration.
// Those two specifiers are declared in fontsource.d.ts instead.
