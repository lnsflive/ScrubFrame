import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const directory = process.argv[2];
const { RELEASE_TAG: tag, GITHUB_REPOSITORY: repository } = process.env;
const { version } = JSON.parse(
  readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"),
);
if (tag !== `v${version}` || !repository) {
  throw new Error(`Expected a repository and the tag v${version}.`);
}

const release = JSON.parse(readFileSync(join(directory, "release.json"), "utf8"));
if (!release.isDraft) throw new Error("Updater manifests must be attached to a draft release.");
const names = new Set(release.assets.map(asset => asset.name));
const packages = [
  ["windows-x86_64", "nsis", "-setup.exe"],
  ["windows-x86_64", "msi", ".msi"],
  ["darwin-aarch64", "app", "_aarch64.app.tar.gz"],
  ["darwin-x86_64", "app", "_x64.app.tar.gz"],
  ["linux-x86_64", "appimage", ".AppImage"],
  ["linux-x86_64", "deb", ".deb"],
  ["linux-x86_64", "rpm", ".rpm"],
];

const platforms = {};
for (const [target, installer, suffix] of packages) {
  const matching = [...names].filter(name => name.endsWith(suffix) && names.has(`${name}.sig`));
  if (matching.length !== 1) {
    throw new Error(`Expected one signed package for ${target}-${installer}, found ${matching.length}.`);
  }
  const [name] = matching;
  const signature = readFileSync(join(directory, `${name}.sig`), "utf8").trim();
  if (!signature) throw new Error(`Empty signature for ${name}.`);
  const url = `https://github.com/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`;
  const entry = { signature, url };
  platforms[`${target}-${installer}`] = entry;
  platforms[target] ??= entry;
}
writeFileSync(join(directory, "latest.json"), JSON.stringify({ version, platforms }, null, 2) + "\n");
