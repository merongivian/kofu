#!/usr/bin/env node
// iOS builds with the builder's own Apple team and bundle id, kept in
// desktop/.env (git-ignored; .env.example shows the lines):
//
//   APPLE_DEVELOPMENT_TEAM=ABCDE12345
//   KOFU_BUNDLE_ID=com.kotoba.player.ABCDE12345
//
//   node scripts/ios.mjs setup         .env made if missing (the team found
//                                      from Xcode's signing certificate)
//   node scripts/ios.mjs build [...]   `tauri ios build [...]` with them
//   node scripts/ios.mjs ipa           a release .ipa to share (dist-ipa/),
//                                      for AltStore / SideStore / Sideloadly
//   node scripts/ios.mjs unsigned [v]  an unsigned release .ipa (no Apple
//                                      account: CI), version v if given;
//                                      AltStore / SideStore sign it
//   node scripts/ios.mjs project       gen/apple's Xcode project made again
//                                      from project.yml (XcodeGen), with no
//                                      team written into it
//
// The team and bundle id reach Xcode through gen/apple/Signing.xcconfig
// (written here, git-ignored), which gen/apple/project.yml includes.

import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline/promises";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const envPath = join(root, ".env");
const apple = join(root, "src-tauri", "gen", "apple");

function readEnv() {
  if (!existsSync(envPath)) return {};
  const env = {};
  for (const line of readFileSync(envPath, "utf8").split("\n")) {
    const match = line.match(/^\s*([A-Z0-9_]+)\s*=\s*"?([^"#\n]*?)"?\s*(#.*)?$/);
    if (match) env[match[1]] = match[2];
  }
  return env;
}

/** Teams of the Apple Development certificates in the keychain (Xcode
 * makes one when you sign in with your Apple ID): [{ id, name }]. */
function teams() {
  let pems = "";
  try {
    pems = execFileSync("security", ["find-certificate", "-a", "-c", "Apple Development", "-p"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
  } catch {
    return [];
  }
  const found = new Map();
  for (const pem of pems.match(/-----BEGIN CERTIFICATE-----[\s\S]+?-----END CERTIFICATE-----/g) ?? []) {
    try {
      const subject = execFileSync("openssl", ["x509", "-noout", "-subject", "-nameopt", "multiline,utf8,-esc_msb"], {
        input: pem,
        encoding: "utf8",
      });
      const id = subject.match(/organizationalUnitName\s*=\s*(\w+)/)?.[1];
      const name = subject.match(/organizationName\s*=\s*(.+)/)?.[1]?.trim() ?? "";
      if (id) found.set(id, name);
    } catch {
      // Not readable: skipped.
    }
  }
  return [...found].map(([id, name]) => ({ id, name }));
}

async function setup({ quiet = false } = {}) {
  const env = readEnv();
  let team = process.env.APPLE_DEVELOPMENT_TEAM || env.APPLE_DEVELOPMENT_TEAM;
  if (!team) {
    const found = teams();
    if (found.length === 0) {
      console.error(
        "No Apple Development certificate found. Open Xcode → Settings → Accounts, sign in with your Apple ID,\n" +
          "then Manage Certificates → + → Apple Development. Or put APPLE_DEVELOPMENT_TEAM=<team id> in desktop/.env.",
      );
      process.exit(1);
    }
    if (found.length === 1) {
      team = found[0].id;
    } else {
      found.forEach((t, i) => console.log(`${i + 1}. ${t.name} (${t.id})`));
      const rl = createInterface({ input: process.stdin, output: process.stdout });
      const pick = Number(await rl.question("Which team? "));
      rl.close();
      team = found[pick - 1]?.id;
      if (!team) process.exit(1);
    }
  }
  // A bundle id of one's own: Apple gives each id to one team only.
  const bundle = process.env.KOFU_BUNDLE_ID || env.KOFU_BUNDLE_ID || `com.kotoba.player.${team}`;
  if (!env.APPLE_DEVELOPMENT_TEAM || !env.KOFU_BUNDLE_ID) {
    const rest = existsSync(envPath)
      ? readFileSync(envPath, "utf8")
          .split("\n")
          .filter((line) => !/^\s*(APPLE_DEVELOPMENT_TEAM|KOFU_BUNDLE_ID)\s*=/.test(line))
          .join("\n")
          .trim()
      : "";
    writeFileSync(
      envPath,
      `APPLE_DEVELOPMENT_TEAM=${team}\nKOFU_BUNDLE_ID=${bundle}\n${rest ? `\n${rest}\n` : ""}`,
    );
    console.log(`Wrote desktop/.env: team ${team}, bundle id ${bundle}`);
  }
  writeFileSync(
    join(apple, "Signing.xcconfig"),
    `// Written by scripts/ios.mjs from desktop/.env. Don't edit.\nDEVELOPMENT_TEAM = ${team}\nKOFU_BUNDLE_ID = ${bundle}\n`,
  );
  if (!quiet) console.log(`Signing with team ${team} as ${bundle}`);
  return { team, bundle };
}

function tauri(args, team) {
  const result = spawnSync("npx", ["tauri", "ios", ...args], {
    cwd: root,
    stdio: "inherit",
    env: { ...process.env, APPLE_DEVELOPMENT_TEAM: team },
  });
  if (result.status !== 0) process.exit(result.status ?? 1);
}

const [command = "setup", ...args] = process.argv.slice(2);
if (command === "setup") {
  await setup();
} else if (command === "build") {
  const { team } = await setup({ quiet: true });
  tauri(["build", ...args], team);
} else if (command === "ipa") {
  const { team } = await setup({ quiet: true });
  tauri(["build", "--target", "aarch64", ...args], team);
  const built = join(apple, "build", "arm64", "Kotoba.ipa");
  const out = join(root, "dist-ipa");
  mkdirSync(out, { recursive: true });
  copyFileSync(built, join(out, "Kofu.ipa"));
  console.log("\nShareable build: desktop/dist-ipa/Kofu.ipa (install it with AltStore, SideStore or Sideloadly)");
} else if (command === "unsigned") {
  // Signing off for the build; the archive packed by hand (Tauri's export
  // step needs a team, so it's expected to fail).
  const version = args[0]?.replace(/^v/, "");
  const signing = join(apple, "Signing.xcconfig");
  const saved = existsSync(signing) ? readFileSync(signing, "utf8") : null;
  writeFileSync(
    signing,
    "DEVELOPMENT_TEAM =\nKOFU_BUNDLE_ID = com.kotoba.player\nCODE_SIGNING_ALLOWED = NO\nCODE_SIGNING_REQUIRED = NO\nCODE_SIGN_IDENTITY =\nCODE_SIGN_ENTITLEMENTS =\n",
  );
  try {
    const archive = join(apple, "build");
    rmSync(join(archive, "desktop_iOS.xcarchive"), { recursive: true, force: true });
    spawnSync("npx", ["tauri", "ios", "build", "--target", "aarch64"], {
      cwd: root,
      stdio: "inherit",
      env: { ...process.env, APPLE_DEVELOPMENT_TEAM: process.env.APPLE_DEVELOPMENT_TEAM || "0000000000" },
    });
    const xcarchive = readdirSync(archive).find((name) => name.endsWith(".xcarchive"));
    const apps = xcarchive && join(archive, xcarchive, "Products", "Applications");
    const app = apps && existsSync(apps) && readdirSync(apps).find((name) => name.endsWith(".app"));
    if (!app) throw new Error("No archived app: the build itself failed (see above).");
    const stage = join(root, "dist-ipa", "stage");
    rmSync(stage, { recursive: true, force: true });
    mkdirSync(join(stage, "Payload"), { recursive: true });
    cpSync(join(apps, app), join(stage, "Payload", app), { recursive: true, verbatimSymlinks: true });
    // The version, in the app and its extension (Tauri writes its own during
    // the build; unsigned, the built app can still be changed).
    if (version) {
      const bundle = join(stage, "Payload", app);
      const plugins = join(bundle, "PlugIns");
      const plists = [join(bundle, "Info.plist")];
      if (existsSync(plugins)) {
        for (const ext of readdirSync(plugins)) plists.push(join(plugins, ext, "Info.plist"));
      }
      for (const plist of plists) {
        for (const key of ["CFBundleShortVersionString", "CFBundleVersion"]) {
          execFileSync("plutil", ["-replace", key, "-string", version, plist]);
        }
      }
    }
    const ipa = join(root, "dist-ipa", "Kofu.ipa");
    rmSync(ipa, { force: true });
    execFileSync("zip", ["-qry", ipa, "Payload"], { cwd: stage });
    rmSync(stage, { recursive: true, force: true });
    console.log(`\nUnsigned build: desktop/dist-ipa/Kofu.ipa${version ? ` (${version})` : ""}`);
  } catch (err) {
    console.error(err.message);
    process.exitCode = 1;
  } finally {
    // Back as they were (process.exit would skip this).
    if (saved === null) rmSync(signing, { force: true });
    else writeFileSync(signing, saved);
  }
} else if (command === "project") {
  // XcodeGen copies the team from Signing.xcconfig into the project: made
  // with a blank one, then the real one written back.
  const signing = join(apple, "Signing.xcconfig");
  writeFileSync(signing, "DEVELOPMENT_TEAM =\nKOFU_BUNDLE_ID = com.kotoba.player\n");
  const result = spawnSync("xcodegen", ["generate"], { cwd: apple, stdio: "inherit" });
  await setup({ quiet: true });
  if (result.status !== 0) process.exit(result.status ?? 1);
} else {
  console.error("Use: node scripts/ios.mjs setup | build [tauri args] | ipa | unsigned [version] | project");
  process.exit(1);
}
