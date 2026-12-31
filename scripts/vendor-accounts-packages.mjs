#!/usr/bin/env node
// Rebuilds frontend/vendor/*.tgz from dantebarbieri/game-accounts at the commit
// that the workspace Cargo.toml pins. The packages are not published to npm, so the packed tarballs are
// committed and installed via `file:` specifiers; CI and Docker never need
// network access to the game-accounts repo for the frontend.
//
// Usage: node scripts/vendor-accounts-packages.mjs
// Then `pnpm install` in frontend/ and commit the tarballs with the lockfiles.
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = "https://github.com/dantebarbieri/game-accounts";
const PACKAGES = ["client", "react"];

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cargo = readFileSync(join(root, "Cargo.toml"), "utf8");
const [REV, ...others] = new Set(Array.from(cargo.matchAll(/game-accounts", rev = "([0-9a-f]{40})"/g), (m) => m[1]));
if (!REV || others.length) throw new Error("Cargo.toml must pin game-accounts and game-ratings to one commit");

const vendor = join(root, "frontend", "vendor");
const work = mkdtempSync(join(tmpdir(), "game-accounts-"));
const shell = process.platform === "win32";
const run = (cmd, args, cwd) => execFileSync(cmd, args, { cwd, stdio: "inherit", shell });

try {
  run("git", ["init", "-q"], work);
  run("git", ["fetch", "-q", "--depth", "1", REPO, REV], work);
  run("git", ["checkout", "-q", "FETCH_HEAD"], work);
  run("pnpm", ["install", "--frozen-lockfile"], work);
  for (const pkg of PACKAGES) run("pnpm", ["--filter", `./packages/${pkg}`, "build"], work);

  mkdirSync(vendor, { recursive: true });
  for (const file of readdirSync(vendor)) if (file.endsWith(".tgz")) rmSync(join(vendor, file));
  for (const pkg of PACKAGES) {
    const dir = join(work, "packages", pkg);
    // pnpm pack rewrites `workspace:*` to the concrete version.
    run("pnpm", ["pack", "--pack-destination", dir], dir);
    for (const file of readdirSync(dir)) {
      if (file.endsWith(".tgz")) renameSync(join(dir, file), join(vendor, file));
    }
  }
  console.log(`Vendored game-accounts@${REV}:`, readdirSync(vendor).join(", "));
} finally {
  rmSync(work, { recursive: true, force: true });
}
