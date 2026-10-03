import json, pathlib, re, tomllib
root = pathlib.Path(__file__).resolve().parents[2]
records = []
def claim(id, text, path, start, end, status='STATIC_VERIFIED', severity='Informational'):
    lines = (root/path).read_text(encoding='utf-8-sig').splitlines()
    records.append(dict(id=id, claim=text, status=status, severity=severity, confidence='HIGH', evidence=[dict(path=path, start=start,end=end,snippet='\n'.join(f'{i}: {lines[i-1]}' for i in range(start,min(end,len(lines))+1)))]))
claim('IQ01','Browser automation has an implemented adapter contract but the shipped backend implementations are fixtures, not CDP/Playwright.', 'features/browser/wind-integration-browser/src/fixture.rs',199,210,'FIXTURE_ONLY')
claim('IQ02','Browser README correctly marks CDP/Playwright not implemented.', 'features/browser/wind-integration-browser/README.md',23,29,'MATCH')
claim('IQ03','WP05 native bridge tests use in-memory VSCode rather than a live extension.', 'tests/system/wp05_native_bridges.rs',49,58,'FIXTURE_ONLY')
claim('IQ04','WP05 desktop effects use FixtureDesktopBridge, not Windows UIA.', 'tests/system/wp05_native_bridges.rs',118,130,'FIXTURE_ONLY')
claim('IQ05','WP05 browser interaction test runs FixtureBrowser.', 'tests/system/wp05_native_bridges.rs',227,235,'FIXTURE_ONLY')
claim('IQ06','VSCode bridge is a port; inspected implementation is FixtureVscodeBridge.', 'features/coding/wind-integration-vscode/src/fixture.rs',108,120,'FIXTURE_ONLY')
claim('IQ07','MCP server implementations in the inspected repository are deterministic fixture and shared-fixture wrappers.', 'integrations/mcp/wind-integration-mcp/src/fixture.rs',15,30,'FIXTURE_ONLY')
claim('IQ08','Research capture ingests caller-supplied extraction text and metadata; it does not fetch the supplied URL.', 'features/research/wind-integration-research/src/adapter.rs',64,92,'PARTIALLY_IMPLEMENTED')
claim('IQ09','Research report verification resolves citations against the adapter source ledger.', 'features/research/wind-integration-research/src/adapter.rs',144,162,'IMPLEMENTED')
claim('IQ10','Meshy has a real reqwest transport in infrastructure, separate from deterministic domain fixtures.', 'infrastructure/adapters/wind-adapters/src/meshy/transport.rs',105,132,'IMPLEMENTED_BUT_NOT_WIRED')
claim('IQ11','Live Meshy requests require a CapabilityBroker; constructing from env alone leaves broker absent.', 'infrastructure/adapters/wind-adapters/src/meshy/transport.rs',30,51,'BLOCKED')
claim('IQ12','Meshy refuses network requests without a configured broker.', 'infrastructure/adapters/wind-adapters/src/meshy/transport.rs',65,89,'IMPLEMENTED')
claim('IQ13','Meshy API key comes from MESHY_API_KEY; no key value collected by audit.', 'features/film/meshy/wind-integration-meshy/src/client.rs',18,38,'DECLARED')
claim('IQ14','Meshy WP09 acceptance is explicitly fixture-only, not a paid API acceptance.', 'tests/system/wp09_meshy_asset.rs',13,25,'FIXTURE_ONLY')
claim('IQ15','Blender script runner spawns the discovered executable with script and concurrent output handling.', 'features/film/blender/wind-integration-blender/src/scripting.rs',195,216,'IMPLEMENTED')
claim('IQ16','Blender process output drains dedicated stdout/stderr reader threads.', 'features/film/blender/wind-integration-blender/src/scripting.rs',268,288,'IMPLEMENTED')
claim('IQ17','Blender live integration test falls back to a fixture and prints BLOCKED_EXTERNAL if install is unavailable.', 'tests/system/wp10_blender_interchange.rs',155,173,'PARTIALLY_IMPLEMENTED')
claim('IQ18','Unreal includes a real headless process runner, despite fixture-only UnrealBridge implementations.', 'features/film/unreal/wind-integration-unreal/src/discovery.rs',456,475,'PARTIALLY_IMPLEMENTED')
claim('IQ19','Unreal placeholder frame generation belongs to FixtureFrameRenderer; it is not evidence that every Unreal path is a production stub.', 'features/film/unreal/wind-integration-unreal/src/render.rs',234,280,'FIXTURE_ONLY')
claim('IQ20','WP11 discovery/headless acceptance includes a FixtureHeadlessRunner fallback.', 'tests/system/wp11_unreal_cinematic.rs',95,116,'PARTIALLY_IMPLEMENTED')
claim('IQ21','Unity has a real ProcessUnityRunner; its pipes are read only after process exit, creating a static pipe saturation timeout risk.', 'features/film/unity/wind-integration-unity/src/discovery.rs',611,634,'STATIC_RISK','Medium')
claim('IQ22','Resolve has a real local TCP bridge client, connecting only to localhost.', 'features/film/resolve/wind-integration-resolve/src/inapp.rs',439,471,'IMPLEMENTED')
claim('IQ23','Resolve live edition smoke test silently returns successfully if lock-satisfying install is absent or app is stopped.', 'features/film/resolve/wind-integration-resolve/tests/live_smoke.rs',40,48,'TEST_COVERAGE_GAP','Low')
claim('IQ24','Resolve live edition test asserts refusal for every running install; a scripting-capable edition can fail this machine-specific test.', 'features/film/resolve/wind-integration-resolve/tests/live_smoke.rs',61,70,'STATIC_RISK','Medium')
claim('IQ25','Capture plugin defaults to Arm::Real rather than synthetic bytes.', 'features/recording/wind-capture/src/bin/wind-capture-plugin.rs',206,224,'IMPLEMENTED')
claim('IQ26','Capture plugin opens RealSegment for the requested target and passes no audio route.', 'features/recording/wind-capture/src/bin/wind-capture-plugin.rs',364,380,'PARTIALLY_IMPLEMENTED')
claim('IQ27','Default checked-in integration deployment registers only capture and names the debug plugin executable.', 'config/integrations.toml',16,33,'INTEGRATED')
claim('IQ28','A release build does not rewrite the integration configuration debug executable path.', 'config/integrations.toml',42,46,'STATIC_RISK','Medium')
claim('IQ29','Runtime loads external executable ProcessPlugins rather than creating the fixture adapters.', 'runtime/wind-runtime/src/composition/integrations.rs',280,312,'INTEGRATED')
claim('IQ30','Plugin launcher verifies executable digest before spawn.', 'integrations/host/wind-integration-host/src/launcher.rs',323,345,'IMPLEMENTED')
claim('IQ31','SDK default reconciliation returns Unsupported rather than blindly replaying effects.', 'integrations/sdk/wind-integration-sdk/src/adapter.rs',147,164,'IMPLEMENTED')
claim('IQ32','CI workspace tests activate all features, but omit required single-thread test execution.', '.github/workflows/ci.yml',68,79,'CONFIG_DRIFT','Medium')
claim('IQ33','scripts/test.ps1 activates all features but also omits --test-threads=1.', 'scripts/test.ps1',31,40,'CONFIG_DRIFT','Medium')
claim('IQ34','CI explicitly enforces capability catalog drift via --check.', '.github/workflows/ci.yml',114,127,'INTEGRATED')
claim('IQ35','CI renderer gate checks TypeScript, Vitest, Vite build and embeds renderer through custom-protocol.', '.github/workflows/ci.yml',451,471,'INTEGRATED')
claim('IQ36','Release gate lacks catalog and renderer gates present in scripts/test.ps1, and omits serialized tests.', 'scripts/release-gate.ps1',63,89,'PARTIAL','Medium')
claim('IQ37','Desktop package script builds host/router sidecars and invokes NSIS packaging; no capture/blender plugin build appears in this script.', 'scripts/package-desktop.ps1',20,42,'PARTIALLY_IMPLEMENTED')
claim('IQ38','CLI packaging is ZIP plus installer and SHA256SUMS, not MSI.', 'scripts/package.ps1',127,166,'IMPLEMENTED')
manifest = tomllib.loads((root/'runtime/wind-runtime/Cargo.toml').read_text(encoding='utf-8-sig'))
ci = (root/'.github/workflows/ci.yml').read_text(encoding='utf-8-sig')
inventory={}
for area in ['features','integrations','tests','scripts']:
    files=list((root/area).rglob('*'))
    files=[p for p in files if p.is_file()]
    inventory[area]={'files':len(files), 'rust_files':sum(p.suffix=='.rs' for p in files), 'cargo_manifests':sum(p.name=='Cargo.toml' for p in files),'test_attributes_static':sum(len(re.findall(r'#\[(?:test|tokio::test)',p.read_text(encoding='utf-8-sig',errors='replace'))) for p in files if p.suffix=='.rs')}
report={'scope':'features / integrations / tests / build-CI-release', 'execution':'No cargo build/test executed by this agent; parent owns execution.', 'shell_commands_executed':25,'tool_commands_note':'25 exec_command calls including collector runs; read-only except report artifacts. Initial RTK.md read was direct to learn prefix requirement; all later commands prefixed rtk.', 'findings':records,'files_inspected':sorted({e['path'] for r in records for e in r['evidence']}),'additional_files_read':['AGENTS.md','docs/audit/README.md','scripts/build.ps1','scripts/build-frontend.ps1','scripts/write-digest-sidecars.ps1','runtime/wind-runtime/Cargo.toml','features/browser/wind-integration-browser/src/backend.rs','features/browser/wind-integration-browser/src/adapter.rs','features/desktop-control/wind-integration-desktop/src/bridge.rs','features/coding/wind-integration-vscode/src/bridge.rs','integrations/mcp/wind-integration-mcp/src/adapter.rs','features/film/meshy/wind-integration-meshy/src/transport.rs','features/film/unreal/wind-integration-unreal/src/bridge.rs','features/film/unity/wind-integration-unity/src/bridge.rs','integrations/host/wind-integration-host/src/transport.rs','tests/architecture/ai_navigation.rs','tests/system/wp06_recording.rs','tests/system/wp13_unity_slice.rs'], 'inventory':inventory,'ci_jobs':re.findall(r'^  ([\w-]+):\s*$',ci.split('jobs:',1)[1],re.M), 'runtime_system_gate_targets':manifest.get('test',[]), 'live_external_verified':False,'blockers':['No paid Meshy acceptance or credential interrogation performed.','No live UIA/CDP/VSCode/MCP backend found in searched production areas.','Installed editor/capture execution not verified by this agent.','Unity pipe saturation risk is static and not reproduced in this audit.']}
report['shell_commands_executed']=37
report['tool_commands_note']='37 exec_command calls through final collector run. Source tree unchanged; report/probe artifacts in audit/2026-10-03 only. No cargo invocation. One PowerShell probe-control command failed with syntax error due outer variable expansion; corrected with a local .ps1 artifact.'
report['execution']='No cargo build/test. Actual ProcessUnityRunner linked with rustc to existing rlib and executed against a fake child in audit directory.'
report['coverage_note']='Inventory scans all area files; files_inspected and additional_files_read list focused contextual readings. Source attributes are static counts, not test pass counts; macro-generated, Python and JS tests excluded.'
unity_record = next(r for r in records if r['id']=='IQ21')
unity_record['status']='REPRODUCED'
unity_record['claim']='Actual ProcessUnityRunner reproducibly times out on a healthy child writing 256KiB stdout and stderr concurrently, while small output succeeds. Both pipes are drained only after exit.'
unity_record['runtime_evidence']={'runner_log':(root/'audit/2026-10-03/unity_pipe_probe.log').read_text(encoding='utf-16'),'direct_control_log':(root/'audit/2026-10-03/unity_direct_control.log').read_text(encoding='utf-16'),'commands':['rtk rustc --edition=2021 audit/2026-10-03/unity_pipe_child.rs -o audit/2026-10-03/mock-unity/2021.3.42f1/Editor/Unity.exe','rtk rustc --edition=2021 audit/2026-10-03/unity_pipe_probe.rs --extern wind_integration_unity=target/debug/deps/libwind_integration_unity-b04f7ea7079d4020.rlib -L dependency=target/debug/deps -o audit/2026-10-03/unity_pipe_probe.exe','rtk proxy powershell -NoProfile -ExecutionPolicy Bypass -File audit/2026-10-03/run_unity_pipe_probe.ps1'],'exit_code':0,'assertions':'Small child exit0 and large child RunnerTimeout(1000) asserted; direct large child exit0 and outputs 262144 bytes on both streams.'}
report['blockers'][-1]='Unity pipe saturation risk reproduced using actual runner and fake child; installed Unity execution still not performed.'
for target_id, path, start, end in [('IQ28','scripts/write-digest-sidecars.ps1',101,136),('IQ28','scripts/build.ps1',57,77),('IQ27','runtime/wind-runtime/src/composition/integrations.rs',85,102)]:
    lines=(root/path).read_text(encoding='utf-8-sig').splitlines()
    next(r for r in records if r['id']==target_id)['evidence'].append(dict(path=path,start=start,end=end,snippet='\n'.join(f'{i}: {lines[i-1]}' for i in range(start,end+1))))
report['files_inspected']=sorted({e['path'] for r in records for e in r['evidence']})
report['integration_matrix']=[
 dict(name='Browser',status='FIXTURE_ONLY',production_wired=False,credentials='Browser session would be needed for authenticated sites; no real backend found',blocker='Missing CDP/Playwright backend',evidence_ids=['IQ01','IQ02','IQ05']),
 dict(name='Desktop UIA',status='FIXTURE_ONLY',production_wired=False,credentials='None; interactive desktop permission would be needed',blocker='Missing real DesktopBridge implementation',evidence_ids=['IQ04']),
 dict(name='VSCode',status='FIXTURE_ONLY',production_wired=False,credentials='None',blocker='Missing extension transport implementation',evidence_ids=['IQ03','IQ06']),
 dict(name='MCP',status='FIXTURE_ONLY',production_wired=False,credentials='Server-specific, not inspected',blocker='Only fixture McpServer implementations found',evidence_ids=['IQ07']),
 dict(name='Research',status='IMPLEMENTED_BUT_NOT_WIRED',production_wired=False,credentials='None for local metadata/calculation',blocker='No fetch connector or default runtime registration',evidence_ids=['IQ08','IQ09','IQ27']),
 dict(name='Meshy',status='IMPLEMENTED_BUT_NOT_WIRED',production_wired=False,credentials='MESHY_API_KEY; credits; CapabilityBroker required',blocker='No production constructor consumer found; paid acceptance not run',evidence_ids=['IQ10','IQ11','IQ12','IQ13','IQ14']),
 dict(name='Blender',status='PARTIALLY_IMPLEMENTED',production_wired='Fallback when config absent; absent from checked-in config',credentials='None; compatible installed executable required',blocker='Checked-in config disables default Blender fallback; live environment not verified',evidence_ids=['IQ15','IQ16','IQ17','IQ27']),
 dict(name='Unreal',status='PARTIALLY_IMPLEMENTED',production_wired=False,credentials='None for installed editor; compatible editor required',blocker='Bridge only fixture; headless runner exists but no default plugin',evidence_ids=['IQ18','IQ19','IQ20']),
 dict(name='Unity',status='PARTIALLY_IMPLEMENTED',production_wired=False,credentials='Installed compatible editor/license needed',blocker='Bridge only fixture; runner output backpressure risk; no default plugin',evidence_ids=['IQ21']),
 dict(name='Resolve',status='PARTIALLY_IMPLEMENTED',production_wired=False,credentials='Armed in-app bridge; compatible running installation and scripting capability',blocker='No default process plugin registration; smoke skips and edition-specific assertion',evidence_ids=['IQ22','IQ23','IQ24']),
 dict(name='Capture / FFmpeg',status='INTEGRATED',production_wired=True,credentials='No API key; Windows target, capture grants and pinned FFmpeg required',blocker='No live capture execution performed by this agent; plugin audio route currently None',evidence_ids=['IQ25','IQ26','IQ27','IQ28'])
]
(root/'audit/2026-10-03/integrations_quality.json').write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
print(json.dumps({'claims':len(records),'inventory':inventory,'ci_job_count':len(report['ci_jobs']),'runtime_gate_targets':len(report['runtime_system_gate_targets']),'all_runtime_targets_gated':all(t.get('required-features')==['system-gates'] for t in report['runtime_system_gate_targets'])},indent=2))
