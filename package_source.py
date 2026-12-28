"""Share one validated source allowlist between PyInstaller and the source ZIP."""
import argparse
from pathlib import Path
from tempfile import NamedTemporaryFile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
OUTPUT = ROOT / 'dist' / 'Relay-source.zip'
FILES = (
    '.gitignore', 'README.md', 'build.ps1', 'requirements.txt',
    'scripts/Verify-MuseLive.ps1', 'scripts/Verify-Relay.template.ps1',
    'desktop.py', 'gemini_skills.py', 'memory.py', 'meta_spark.py',
    'orchestration.py', 'package_source.py', 'project_state.py', 'providers.py', 'relay.py',
    'smoke_ui.py', 'ui.py', 'relay_workflow.py', 'relay.ico',
    'frontend/app.js', 'frontend/flow.css', 'frontend/flow.js', 'frontend/icons.js',
    'frontend/index.html', 'frontend/style.css', 'frontend/transcript.css', 'frontend/transcript.js',
    'frontend/shell.css', 'frontend/inspector.js',
    'test_boundaries.py', 'test_desktop.py', 'test_gemini_skills.py',
    'test_memory.py', 'test_meta_spark.py', 'test_orchestration.py', 'test_orchestrator_flow.py',
    'test_planner.py', 'test_project_state.py', 'test_relay.py', 'test_routing.py',
    'test_direct_chat.py', 'test_direct_providers.py',
    'test_ui_orchestrator.py', 'muse_mcp.py', 'test_muse_mcp.py',
)


def release_sources():
    paths = {name: ROOT / name for name in FILES}
    for name, path in paths.items():
        if not path.is_relative_to(ROOT) or not path.is_file() or path.resolve() != path:
            raise FileNotFoundError(f'Missing or redirected release source: {name}')
    return paths


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--frontend', action='store_true', help='List only the packaged UI files and exit')
    args = parser.parse_args()
    paths = release_sources()
    if args.frontend:
        for name in paths:
            if name.startswith('frontend/'):
                print(name)
        return

    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=OUTPUT.parent, delete=False) as stream:
        temporary = Path(stream.name)
    try:
        with ZipFile(temporary, 'w') as archive:
            for name, path in paths.items():
                # Use a fixed timestamp so a clean checkout reproduces the ZIP.
                entry = ZipInfo('Relay/' + name)
                entry.create_system = 0
                archive.writestr(entry, path.read_bytes(), compress_type=ZIP_DEFLATED, compresslevel=8)
        with ZipFile(temporary) as archive:
            bad = archive.testzip()
            if bad or archive.namelist() != ['Relay/' + name for name in FILES]:
                raise ValueError(f'Invalid source archive: {bad or "unexpected file list"}')
            for name, path in paths.items():
                if archive.read('Relay/' + name) != path.read_bytes():
                    raise ValueError(f'Source changed during packaging: {name}')
        temporary.replace(OUTPUT)
    finally:
        temporary.unlink(missing_ok=True)
    print(f'Created {OUTPUT} with {len(FILES)} allowlisted source files.')


if __name__ == '__main__':
    main()
