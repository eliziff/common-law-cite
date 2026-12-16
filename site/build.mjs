import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import * as esbuild from "esbuild";

const here = import.meta.dirname;
const dist = path.join(here, "dist");
rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });

await esbuild.build({
  entryPoints: [path.join(here, "src/main.tsx")],
  bundle: true,
  format: "esm",
  minify: true,
  sourcemap: false,
  target: ["es2022"],
  jsx: "automatic",
  external: ["./wasm/index.js"],
  outfile: path.join(dist, "app.js"),
});

const twCli = path.join(here, "node_modules", "@tailwindcss", "cli", "dist", "index.mjs");
execFileSync(
  process.execPath,
  [twCli, "-i", path.join(here, "src/app.css"), "-o", path.join(dist, "app.css"), "--minify"],
  { cwd: here, stdio: "inherit" },
);

writeFileSync(
  path.join(dist, "index.html"),
  `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>common-law-cite</title>
  <link rel="icon" href="data:,">
  <link rel="stylesheet" href="./app.css">
</head>
<body>
  <div id="root"></div>
  <script type="module" src="./app.js"></script>
</body>
</html>
`,
);

const wasmDir = path.join(here, "wasm");
if (existsSync(wasmDir)) {
  cpSync(wasmDir, path.join(dist, "wasm"), { recursive: true });
}
console.log("Built site/dist");
