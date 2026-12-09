import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { assertProjectionBridgeContract, patchGradle, patchManifest, patchProperties } from './prepare-android.mjs';

const template = `android {
 compileSdk = 37
 namespace = "com.ygvlive.lanvox"
 defaultConfig { applicationId = "com.ygvlive.lanvox"; targetSdk = 37 }
 buildTypes { getByName("release") { isMinifyEnabled = true } }
}`;
test('release configuration is repeatable and uses process credentials without embedding secrets', () => {
  const result = patchGradle(template);
  assert.equal(patchGradle(result), result);
  assert.match(result, /compileSdk = 36/);
  assert.match(result, /targetSdk = 36/);
  assert.match(result, /ndkVersion = "28.2.13676358"/);
  assert.match(result, /signingConfig = signingConfigs.getByName\("release"\)/);
  for (const name of ['ANDROID_KEYSTORE_FILE', 'ANDROID_KEYSTORE_PASSWORD', 'ANDROID_KEY_ALIAS', 'ANDROID_KEY_PASSWORD']) {
    assert.ok(result.includes(`System.getenv("${name}")`));
  }
});
test('unexpected templates, old package IDs, and custom signing fail before modification', () => {
  assert.throws(() => patchGradle(template.replaceAll('com.ygvlive.lanvox', 'io.lanvox.desktop')));
  assert.throws(() => patchGradle(template.replace('buildTypes', 'signingConfigs {}\n buildTypes')));
  assert.throws(() => patchGradle(template.replace('getByName("release")', 'create("other")')));
});
test('network permission patch preserves other manifest declarations and is repeatable', () => {
  const source = '<manifest><uses-permission android:name="android.permission.INTERNET" /><application /></manifest>';
  const result = patchManifest(source);
  assert.equal(patchManifest(result), result);
  assert.match(result, /<application\s*>/);
  assert.match(result, /android:name="\.LanVoxAudioService"/);
  assert.match(result, /android:foregroundServiceType="microphone"/);
  assert.match(result, /android.permission.RECORD_AUDIO/);
  assert.match(result, /android.permission.FOREGROUND_SERVICE_MICROPHONE/);
  assert.match(result, /android.permission.ACCESS_NETWORK_STATE/);
  assert.match(result, /android.permission.FOREGROUND_SERVICE_MEDIA_PROJECTION/);
  assert.match(result, /<service android:name="\.LanVoxProjectionService" android:exported="false" android:stopWithTask="true" android:foregroundServiceType="mediaProjection"/);
});
test('projection declaration preserves the existing microphone service and permissions', () => {
  const source = '<manifest><uses-permission android:name="android.permission.INTERNET" />' +
    '<application><service android:name=".LanVoxAudioService" android:exported="false" android:stopWithTask="true" android:foregroundServiceType="microphone" /></application></manifest>';
  const result = patchManifest(source);
  assert.equal(patchManifest(result), result);
  assert.equal((result.match(/android:name="\.LanVoxAudioService"/g) || []).length, 1);
  assert.equal((result.match(/android:name="\.LanVoxProjectionService"/g) || []).length, 1);
  assert.equal((result.match(/android.permission.FOREGROUND_SERVICE_MEDIA_PROJECTION/g) || []).length, 1);
  assert.match(result, /android:foregroundServiceType="microphone"/);
  assert.doesNotMatch(result, /microphone\|mediaProjection|mediaProjection\|microphone/);
});
test('projection patch rejects a manifest without an application close target', () => {
  assert.throws(() => patchManifest('<manifest><uses-permission android:name="android.permission.INTERNET" /></manifest>'));
});
test('signing credentials cannot be serialized into Gradle configuration cache', () => {
  for (const source of ['org.gradle.configuration-cache=true\nother=value\n', 'other=value\n']) {
    const result = patchProperties(source);
    assert.match(result, /^org\.gradle\.configuration-cache=false$/m);
    assert.equal(patchProperties(result), result);
    assert.match(result, /other=value/);
  }
});

test('projection JNI entry points remain exact under release shrinking', () => {
  const path = fileURLToPath(new URL('../apps/desktop/src-tauri/android/ProjectionNativeBridge.kt', import.meta.url));
  const source = readFileSync(path, 'utf8');
  assert.doesNotThrow(() => assertProjectionBridgeContract(source));
  assert.throws(() => assertProjectionBridgeContract(source.replace('@Keep external fun nativeSubmitImage', 'external fun nativeSubmitImage')),
    /retain its exact name/);
  assert.throws(() => assertProjectionBridgeContract(source.replace('nativeOwnerClosed', 'nativeOwnerFinished')),
    /retain its exact name|method set changed/);
});
