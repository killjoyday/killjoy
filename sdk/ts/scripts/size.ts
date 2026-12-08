// Reports what the SDK costs an application: each entry point bundled with
// its dependencies for a browser, minified, and gzipped.
//
//   pnpm size

import { gzipSync } from "node:zlib";
import { build } from "esbuild";

const entries = {
  "@killjoy/client (KilljoyClient and everything under it)": "src/index.ts",
  "@killjoy/client/protocol (no client, no network)": "src/protocol.ts",
};

const kb = (bytes: number) => `${(bytes / 1024).toFixed(1)} kB`;

for (const [name, entry] of Object.entries(entries)) {
  const result = await build({
    entryPoints: [entry],
    bundle: true,
    minify: true,
    format: "esm",
    platform: "browser",
    target: "es2022",
    write: false,
    metafile: true,
  });
  const code = result.outputFiles[0]!.contents;
  // How much of the bundle is the SDK's own code and how much its dependencies.
  let own = 0;
  let deps = 0;
  for (const [path, input] of Object.entries(Object.values(result.metafile.outputs)[0]!.inputs)) {
    if (path.includes("node_modules")) deps += input.bytesInOutput;
    else own += input.bytesInOutput;
  }
  console.log(`${name}`);
  console.log(`  minified ${kb(code.length)}, gzipped ${kb(gzipSync(code).length)} (SDK ${kb(own)}, @noble/* ${kb(deps)})`);
}
