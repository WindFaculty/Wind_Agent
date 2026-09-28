/**
 * Ambient types Vite injects into the build graph.
 *
 * This is the one file `npm create vite` scaffolds and everything hand-rolled
 * forgets. Without it `import "./styles.css"` in `main.tsx` is TS2882
 * ("cannot find module or type declarations for side-effect import"): `tsc` is
 * the only step that reads this, and the bundler that rewrites the import never
 * runs during `typecheck`, so the import looks broken to the one tool that has
 * an opinion.
 */
/// <reference types="vite/client" />
