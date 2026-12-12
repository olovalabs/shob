"""Paired tasks on a pinned Shob checkout, with independent Rust assertions."""
import subprocess
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REVISION = '67e05b3ff7b60ef71b76730637b0a03e93c03868'
SOURCE = Path('src/token_efficiency/minimize.rs')
TASKS = {
    'output-budget': (
        'Fix the hard byte budget in src/token_efficiency/minimize.rs. Include the elision '
        'notice in max_bytes. Keep a UTF-8-safe prefix, retain the lines elided notice when '
        'it fits, handle zero and tiny budgets, and preserve statistics. Only edit this module.',
        r'''
#[test]
fn budget_includes_notice() {
    let input = "line 🦀\n".repeat(4) + &"Ω".repeat(1024);
    for cap in [0, 1, 2, 3, 17, 43, 51, 52, 63, 64, 97, 255, 512] {
        let (out, stats) = minimize(&input, cap);
        assert!(out.len() <= cap, "budget {cap}, got {}", out.len());
        assert!(stats.capped);
        assert_eq!(stats.bytes_in, input.len());
        assert_eq!(stats.bytes_out, out.len());
        if cap >= 97 {
            assert!(out.starts_with("line 🦀"));
            assert!(out.contains("lines elided"));
        }
    }
}
'''),
    'path-noise': (
        'In src/token_efficiency/minimize.rs, fix path noise filtering. Match whole path '
        'components, including on Windows. Do not discard similarly named source paths or '
        'lockfile backups. Keep filtering the existing generated paths and count dropped '
        'lines accurately. Only edit this module.',
        r'''
#[test]
fn noise_obeys_component_boundaries() {
    let keep = "src/redist/main.ts\nsrc/notnode_modules/mod.js\nCargo.lock.bak\nmy.git/data\n";
    let input = format!("{}{}", keep, "src/dist/x\nC:\\proj\\target\\debug\\x\nproj/Cargo.lock\n.venv/bin/python\n");
    let (out, stats) = minimize(&input, 4096);
    assert_eq!(out, keep);
    assert_eq!(stats.noise_lines, 4);
}
'''),
}


def checkout(project):
    # No history, local remotes, untracked files or changes from another attempt.
    with tempfile.TemporaryFile() as archive:
        subprocess.run(['git', 'archive', '--format=tar', REVISION], cwd=ROOT,
                       check=True, stdout=archive, timeout=60)
        archive.seek(0)
        with tarfile.open(fileobj=archive, mode='r:') as files:
            files.extractall(project, filter='data')
    subprocess.run(['git', 'init', '-q'], cwd=project, check=True)
    subprocess.run(['git', 'add', '-f', '--', '.'], cwd=project, check=True)
    subprocess.run(['git', '-c', 'user.name=Benchmark', '-c', 'user.email=bench@localhost',
                    '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Baseline'], cwd=project, check=True)
    return (project / SOURCE).read_bytes()


def grade(project, task, original):
    path = project / SOURCE
    if not path.is_file() or path.resolve() != path or path.stat().st_size > 256 * 1024:
        return False, 'Expected a regular source module.'
    changed = subprocess.check_output(['git', 'diff', '--name-only', '-z', 'HEAD'], cwd=project)
    if any(name not in (b'', SOURCE.as_posix().encode()) for name in changed.split(b'\0')):
        return False, 'Revert unrelated changes to tracked files.'
    # Restore the original tests even if the agent changed or removed them.
    implementation = path.read_bytes().split(b'#[cfg(test)]', 1)[0]
    tests = original[original.index(b'#[cfg(test)]'):]
    with tempfile.TemporaryDirectory(prefix='shob-grader-') as temp:
        root = Path(temp)
        (root / 'grade.rs').write_bytes(implementation + b'\n' + tests + TASKS[task][1].encode())
        binary = root / 'grade.exe'
        for command in (['rustc', '--edition=2024', '--test', 'grade.rs', '-o', binary], [binary]):
            with tempfile.TemporaryFile() as output:
                result = subprocess.run(command, cwd=root, stdin=subprocess.DEVNULL, stdout=output,
                                        stderr=subprocess.STDOUT, timeout=30)
                if result.returncode:
                    output.seek(max(0, output.tell() - 4096))
                    return False, output.read().decode(errors='replace')
    return True, ''
