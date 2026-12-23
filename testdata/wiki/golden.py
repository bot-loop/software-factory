#!/usr/bin/env python3
"""wiki 대조 사례와 골든 출력을 옛 구현(llm-wiki의 tools/lint.py)으로 쓴다.

사용: python3 testdata/wiki/golden.py <llm-wiki 저장소> [> testdata/wiki/golden.json]

llm-wiki의 tests/test_lint.py를 돌리면서 시험이 검사기를 부를 때마다 그때의 폴더를 사례로 떠 둔다.
사례마다 점검 전부를 돌려 표준 출력과 종료 코드를 적고, 원본을 쓰는 점검은 바뀐 파일도 적는다.
새 구현으로는 골든을 쓰지 않는다. 그러면 자기 자신과 견주게 된다.
"""
import base64
import contextlib
import datetime
import hashlib
import io
import json
import os
import shutil
import sys
import tempfile
import unicodedata
import unittest
from pathlib import Path

os.environ.update(COLUMNS="80", NO_COLOR="1")
REPO = Path(sys.argv[1]).resolve()
sys.path[:0] = [str(REPO / "tests"), str(REPO / "tools")]
import lint  # noqa: E402
import test_lint  # noqa: E402

TODAY = datetime.date(2026, 12, 20)
# 사례마다 돌리는 점검. 끝의 둘은 원본을 쓴다.
STANDARD = [
    [], ["--uncited"], ["--stale-norms"], ["--repeated-findings"], ["--retire-candidates"], ["--conflicts"],
    ["--candidates"], ["--compression"], ["--similar"], ["--orphans"], ["--cold"], ["--cold", "1"], ["--newer-sources"],
    ["--superseded"], ["--weak-norms"], ["--overdue"], ["--co-trigger"], ["--co-trigger", "--max-bytes", "300"],
    ["--add-raw"], ["--collect-runs", "{root}/norms/runs"],
]
# 인자만 보는 사례. 빈 폴더에 가까운 첫 사례에서 돌린다.
ARGV = [
    ["--help"], ["-h"], ["-hx"], ["-h=x"], ["--he"], ["--c"], ["--c=3"], ["--co"], ["--unc"], ["--uncited=x"], ["--cold", "-5"], ["--cold", "0"],
    ["--cold", "x"], ["--cold="], ["--cold=1_0"], ["--cold", "5", "6"], ["--cold", "--"], ["--since-days"], ["--since-days", "x"], ["--since-days", " 7 "],
    ["--since-days", "-7"], ["--uncited", "--orphans"], ["--cold", "--orphans"], ["--retire-candidates", "--uncited"], ["foo", "-x", "--bar"],
    ["--", "foo"], ["--uncited", "--", "--orphans"], ["--root", "--"], ["--max-bytes", "5"], ["--max-bytes", "5", "--uncited"], ["-a b"],
    ["--uncited", "--uncited"], ["--uncited", "zz"], ["--since-days", "1", "--zz=3", "-5"], ["--foo bar"], [""], ["-"], ["-5"], ["-.5"], ["-5x"],
    ["--orphans", "--c"], ["--uncited", "--orphans", "--c"], ["--cold", "x", "--c"], ["--collect-runs"], ["--unused-norms", "{root}/없는 파일"], ["--norm-effect", "{root}/없는 파일"],
]


def text_of(data: bytes):
    """파일 하나. 글이 아니면 base64이고, 비밀값 모양의 시험 글은 저장소 검사에 걸리지 않게 조각으로 나눈다."""
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return {"base64": base64.b64encode(data).decode()}
    if lint.secret_hits(text):
        return {"parts": [text[i:i + 6] for i in range(0, len(text), 6)]}
    return text


def tree(root: Path) -> dict:
    """폴더 안의 파일과 빈 폴더(이름이 /로 끝남)."""
    found = {}
    for path in sorted(root.rglob("*")):
        rel = path.relative_to(root).as_posix()
        if path.is_file():
            found[rel] = path.read_bytes()
        elif path.is_dir() and not any(path.iterdir()):
            found[rel + "/"] = b""
    return found


def plant(root: Path, files: dict) -> None:
    for rel, data in files.items():
        path = root / rel
        if rel.endswith("/"):
            path.mkdir(parents=True, exist_ok=True)
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


def on_day(day: datetime.date):
    class Fixed(datetime.date):
        @classmethod
        def today(cls):
            return cls(day.year, day.month, day.day)

    class Module:
        date = Fixed

    return Module


def run(files: dict, day: datetime.date, args: list, stdin: str | None) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        plant(root, files)
        out, err = io.StringIO(), io.StringIO()
        keep, lint.datetime = lint.datetime, on_day(day)
        before, sys.stdin = sys.stdin, io.StringIO(stdin or "")
        argv0, sys.argv[0] = sys.argv[0], "lint.py"
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = lint.main(["--root", str(root)] + [a.replace("{root}", str(root)) for a in args])
        except SystemExit as e:
            code = e.code or 0
        except Exception:  # 트레이스백으로 끝나는 실행. 글은 견주지 않는다
            code, err = 1, io.StringIO("traceback")
        finally:
            lint.datetime, sys.stdin, sys.argv[0] = keep, before, argv0
        got = {"args": args, "code": code, "out": out.getvalue().replace(str(root), "{root}")}
        if err.getvalue():
            got["err"] = err.getvalue().replace(str(root), "{root}")
        if stdin is not None:
            got["stdin"] = stdin
        after = tree(root)
        changed = {rel: text_of(data) for rel, data in after.items() if files.get(rel) != data}
        if changed:
            got["changed"] = changed
        return got


snapshots: dict = {}  # 지문 -> (이름, 파일, 오늘, 더 돌릴 인자)
current = [""]
depth = [0]


def snap(root: Path, day=TODAY, extra=None, stdin=None) -> None:
    files = tree(root)
    key = hashlib.sha256(repr((sorted(files.items()), day)).encode()).hexdigest()
    case = snapshots.setdefault(key, (current[0], files, day, []))
    if extra is not None and (extra, stdin) not in case[3]:
        case[3].append((extra, stdin))


def watch(name: str):
    real = getattr(lint, name)

    def called(*args, **kw):
        if depth[0]:
            return real(*args, **kw)
        extra = stdin = None
        day = next((a for a in args if isinstance(a, datetime.date)), TODAY)
        if name == "main":
            argv = args[0]
            if "--root" not in argv:
                return real(*args, **kw)
            root = Path(argv[argv.index("--root") + 1])
            extra = [a.replace(str(root), "{root}") for a in argv if a not in ("--root", str(root))]
            if "-" in argv and isinstance(sys.stdin, io.StringIO):
                stdin = sys.stdin.getvalue()
        else:
            root = args[0]
            if name == "norm_effect":
                extra, stdin = ["--norm-effect", "-"], args[1]
            elif name == "co_trigger":
                extra = ["--co-trigger", "--max-bytes", str(args[1])]
            elif name == "cold":
                extra = ["--cold", str(args[2])]
            elif name in ("unused_norms", "retire_candidates") and args[1] is not None:
                extra, stdin = ["--" + name.replace("_", "-"), "-", "--since-days", str(args[3])], "\n".join(sorted(args[1]))
        snap(root, day, extra, stdin)
        depth[0] += 1
        try:
            return real(*args, **kw)
        finally:
            depth[0] -= 1

    setattr(lint, name, called)
    return real


WATCHED = ["main", "check", "uncited", "stale_norms", "repeated_findings", "retire_candidates", "conflicts", "candidates", "compression",
           "similar_pages", "orphans", "cold", "newer_sources", "superseded", "weak_norms", "overdue", "co_trigger", "norm_effect",
           "unused_norms", "add_raw", "collect_runs"]


def by_hand() -> list:
    """llm-wiki의 시험이 만들지 않는 폴더."""
    page = "---\ntitle: {}\nsources: [{}]\nupdated: 2026-12-08\n---\n{}\n"
    norm = "---\ntitle: {}\nsources: [{}]\nupdated: 2026-12-08\napproved_by: me\napproved_on: 2026-12-08\n---\n{}\n"
    raw = "raw/2026-12-08-a.md"
    base = {raw: "원본", "raw/MANIFEST": f"{hashlib.sha256('원본'.encode()).hexdigest()}  {raw}\n",
            "wiki/가.md": page.format("가", raw, "본문"), "wiki/index.md": "# 목차\n- [[가]]\n"}
    nfd = unicodedata.normalize("NFD", "가")
    cases = {
        "빈 폴더": {},
        "raw만": {raw: "원본"},
        "글이 아닌 페이지": {**base, "wiki/나.md": b"\xff\xfe"},
        "글이 아닌 규범": {**base, "norms/나.md": b"---\n\xff"},
        "글이 아닌 원본": {**base, "raw/2026-12-09-b.md": b"\xff password=abcdefgh1\n"},
        "글이 아닌 실행 기록": {**base, "norms/runs/T-1.md": b"### \xff\n"},
        "페이지 이름의 폴더": {**base, "wiki/폴더.md/": ""},
        "하위 폴더의 글": {**base, "wiki/아래/나.md": "x", "norms/아래/runs/나.md": "x", "norms/runs/T-1.md": "### 2026-12-09 10:00 published\n"},
        "숨은 파일": {**base, "wiki/.md": "x", "wiki/.숨김.md": "x", "raw/.DS_Store": "x", "raw/하위/2026-12-08-b.md": "x"},
        "자모가 풀린 이름": {**base, f"wiki/{nfd}나.md": page.format("가나", raw, "[[가]]"), f"raw/2026-12-09-{nfd}.md": "x"},
        "줄바꿈이 다른 글": {**base, "raw/2026-12-09-b.md": "a\r\nb\rpassword=abcdefgh1\r\n", "retired-terms.txt": "옛말 -> 새말\r\n옛말 -> 또\x85둘\n",
                       "README.md": "옛말\r\n", "wiki/나.md": page.format("나", raw, "본문").replace("\n", "\r\n")},
        "보이지 않는 글자": {**base, "wiki/나.md": "---\ntitle: 나\u200b\u00a0\t'\n---\n", "wiki/다.md": "---\ntitle: 다\nupdated: 2026-13-01\nz: '\n---\n",
                       "wiki/라.md": "---\ntitle: 라'\"\\\nsources: []\nupdated: ２０２６-１２-０１\nzz: 1\n---\n"},
        "본문이 적은 원본": {**base, "wiki/나.md": page.format("나", raw, "raw/2026-12-09-%EA%B0%80.md xraw/2026-12-09-b.md https://h/raw/2026-12-09-c.md "
                                                      "raw/2026-12-09-%FF.md raw/raw/2026-12-09-d.md raw/2026-12-09-가 나.md\n~~~\nraw/2026-12-09-e.md\n~~~~")},
        "원본보다 긴 이름과 소문자": {**base, "raw/2026-12-10-b.md": "İstanbul ΣΑΣ 제목", "wiki/ΣΑΣ.md": page.format("ΣΑΣ", raw, "[[가]]"),
                            "wiki/İSTANBUL.md": page.format("İSTANBUL", raw, "[[가]]"), "norms/조건.md": norm.format("조건", raw, "x"),
                            "norms/ACCEPTANCE.md": norm.format("ACCEPTANCE", raw, "x")},
        "비슷한 제목": {**base, **{f"wiki/{t}.md": page.format(t, raw, b) for t, b in (
            ("에이전트 검증 단계의 실행 기록", "가나다라마바사 아자차카타파하 " * 3), ("에이전트 검증 단계의 실행기록 둘", "가나다라마바사 아자차카타파하 거너더러 " * 3),
            ("abab" * 60, "x"), ("baba" * 60 + "c", "y"))}},
        "지적의 경로": {**base, **{f"raw/2026-12-{d}-실행-T-1.md": f"### 2026-12-{d} 10:00 failed\n시도 1 리뷰 지적:\n  - [a-b] 가/나.go:3 //x.go ./c.d.py a.b.c.toolong ..e.rs é/f_g.ts:x 12.5\n  딴 줄\n  - [c] x\n끝\n  - [d] y\n"
                                for d in ("09", "10")}},
        "머리말 키가 여럿 빠짐": {**base, "wiki/나.md": "---\n---\n", "norms/다.md": "---\n---\n", "norms/라.md": "---\nb: 1\na: 1\n---\n"},
        # 비밀값 모양의 글은 이 파일에 그대로 남지 않게 이어 붙인다
        "비밀값마다 한 줄": {**base, "raw/2026-12-09-b.md": "\n".join([
            "gh" + "p_" + "a1" * 18, "github" + "_pat_" + "a" * 22, "s" + "k-" + "a" * 20, "xo" + "xb-" + "1" * 10, "AK" + "IA" + "A1" * 8,
            "-----BEGIN " + "PRIVATE KEY-----", "DB_PASS" + "WORD=abcdefgh1", "db://u:" + "abcdefgh1@db.internal/x", "db://u:" + "abcdefgh1@example.com/x",
            "db://u:" + "abcdefgh1@example.com.evil/x", "db://u:" + "abcdefgh1@localhost db://u:" + "abcdefgh1@h", "xs" + "k-" + "a" * 20, "AK" + "IA" + "A1" * 8 + "Z"])},
        "등록한 줄의 모양": {**base, "raw/MANIFEST": f"\n{'0' * 64}  {raw}\nabc\n  \n0  raw/없는.md\n"},
    }
    return [(name, {rel: v if isinstance(v, bytes) else v.encode() for rel, v in files.items()}, TODAY, []) for name, files in cases.items()]


class Named(unittest.TextTestResult):
    def startTest(self, test):
        current[0] = test._testMethodName
        super().startTest(test)


reals = {name: watch(name) for name in WATCHED}
with open(os.devnull, "w") as null, contextlib.redirect_stdout(null):
    result = unittest.TextTestRunner(stream=null, resultclass=Named).run(unittest.defaultTestLoader.loadTestsFromModule(test_lint))
if not result.wasSuccessful():
    sys.exit("llm-wiki의 시험이 실패했습니다. 골든을 쓰지 않습니다")
for name, real in reals.items():
    setattr(lint, name, real)

cases = []
for name, files, day, extra in list(snapshots.values()) + by_hand():
    runs = [run(files, day, args, None) for args in STANDARD]
    # 출력 없이 0으로 끝난 실행은 적지 않는다. 시험은 standard를 모두 돌리고 적히지 않은 것은 그렇게 끝나야 한다고 본다
    runs = [r for r in runs if r["code"] or r["out"] or "err" in r or "changed" in r]
    runs += [run(files, day, args, stdin) for args, stdin in extra if args not in STANDARD]
    cases.append({"name": f"{len(cases)}-{name}", "today": day.isoformat(), "files": {rel: text_of(d) for rel, d in files.items()}, "runs": runs})
argv = [run(next(iter(snapshots.values()))[1], TODAY, args, None) for args in ARGV]
lint_sha = hashlib.sha256((REPO / "tools" / "lint.py").read_bytes()).hexdigest()
json.dump({"lint_sha256": lint_sha, "standard": STANDARD, "argv": argv, "cases": cases}, sys.stdout, ensure_ascii=False, indent=1)
print()
