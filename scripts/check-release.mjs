import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = (path) => readFileSync(resolve(root, path), 'utf8');
const pkg = JSON.parse(read('apps/desktop/package.json'));
const config = JSON.parse(read('apps/desktop/src-tauri/tauri.conf.json'));
const rustVersion = (path) => read(path).match(/^version\s*=\s*"([^"]+)"/m)?.[1];
const versions = [pkg.version, config.version, rustVersion('Cargo.toml'), rustVersion('apps/desktop/src-tauri/Cargo.toml')];
if (versions.some((v) => v !== pkg.version)) throw new Error(`Release versions differ: ${versions.join(', ')}`);
if (!/^\d+\.\d+\.\d+$/.test(pkg.version)) throw new Error('Use a numeric major.minor.patch release version for Android and MSI.');
if (config.identifier !== 'com.ygvlive.lanvox') throw new Error('Unexpected application identifier.');
const tag = process.argv[2];
if (tag && tag !== `v${pkg.version}`) throw new Error(`Tag ${tag} does not match v${pkg.version}.`);
console.log(`LanVox ${pkg.version} (${config.identifier})${tag ? ` / ${tag}` : ''}`);
