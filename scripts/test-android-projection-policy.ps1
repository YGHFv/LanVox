[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$android = Join-Path $repo 'apps/desktop/src-tauri/gen/android'
$wrapper = Join-Path $android $(if ($IsWindows) { 'gradlew.bat' } else { 'gradlew' })
if (-not (Test-Path -LiteralPath $wrapper -PathType Leaf)) {
    throw 'Build the Android application first; its generated Gradle wrapper and cached Kotlin compiler are required.'
}
$scratchRoot = [IO.Path]::GetFullPath((Join-Path $repo '.packaging'))
$scratch = Join-Path $scratchRoot ('projection-policy-' + [guid]::NewGuid().ToString('N'))
$previous = Get-Location
try {
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    $initScript = Join-Path $scratch 'projection-policy.gradle'
    # Reuse the compiler/dependencies selected by the actual Android app. Offline
    # mode forbids a separate compiler download. These tasks have no app/Rust
    # build dependency and compile only the platform-free production policy/test.
    [IO.File]::WriteAllText($initScript, @'
gradle.projectsEvaluated {
    def root = gradle.rootProject
    // Init scripts also run against buildSrc/included builds. Only the actual
    // Android root owns :app and its compiler configuration.
    def app = root.findProject(':app')
    if (app == null) return
    def compiler = app.configurations.getByName('kotlinCompilerClasspath')
    def sourceRoot = root.providers.gradleProperty('lanvoxPolicySourceRoot').get()
    def output = root.providers.gradleProperty('lanvoxPolicyOutput').get()
    def compilePolicy = root.tasks.register('lanvoxCompileProjectionPolicy', JavaExec) {
        classpath = compiler
        mainClass = 'org.jetbrains.kotlin.cli.jvm.K2JVMCompiler'
        maxHeapSize = '256m'
        args '-no-stdlib', '-no-reflect', '-classpath', compiler.asPath,
            '-jvm-target', '17', '-d', output,
            new File(sourceRoot, 'android/ProjectionLifecyclePolicy.kt').absolutePath,
            new File(sourceRoot, 'android-tests/ProjectionLifecyclePolicyTest.kt').absolutePath
    }
    root.tasks.register('lanvoxTestProjectionPolicy', JavaExec) {
        dependsOn compilePolicy
        classpath = compiler + root.files(output)
        mainClass = 'com.ygvlive.lanvox.ProjectionLifecyclePolicyTest'
        maxHeapSize = '128m'
    }
}
'@)
    Set-Location -LiteralPath $android
    & $wrapper '--offline' '--no-daemon' '--max-workers=1' '--no-configuration-cache' `
        '-Dorg.gradle.jvmargs=-Xmx512m' '--init-script' $initScript `
        "-PlanvoxPolicySourceRoot=$(Join-Path $repo 'apps/desktop/src-tauri')" `
        "-PlanvoxPolicyOutput=$(Join-Path $scratch 'classes')" 'lanvoxTestProjectionPolicy'
    if ($LASTEXITCODE -ne 0) { throw 'Android projection policy compilation or regression failed.' }
} finally {
    Set-Location -LiteralPath $previous
    $resolvedScratch = [IO.Path]::GetFullPath($scratch)
    if (-not $resolvedScratch.StartsWith($scratchRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Unsafe projection policy temporary directory.'
    }
    if (Test-Path -LiteralPath $resolvedScratch) { Remove-Item -LiteralPath $resolvedScratch -Recurse -Force }
}
