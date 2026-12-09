#!/usr/bin/env python3
r"""Python (base-hermes) tarafı karşılaştırma koşumu — hermes-bench-compare/v1.

Protokol bağlamı: BENCHMARKS.md §8 + docs/16 §3 (özellikle §3.5 Python tarafı).
Rust tarafı zaten sürümlü (`crates/hermes-runtime/benches/data/phase5-v1-tekcgu-*
.compare.json`); bu betik yalnızca PYTHON tarafını üretir:

  1. base-hermes'i (salt-okunur referans klon) import ederek ölçüm noktalarına
     bağlanır — hiçbir base-hermes dosyasına yazmaz,
  2. klasik beşlinin offline karşılıklarını koşar (aşağıdaki eşleme tablosu),
  3. ham örneklerden nearest-rank p50/p95/p99 hesaplar (BENCHMARKS.md §1 madde 2),
  4. protokol JSON'unu (`side: "python"`) + ham örnek JSON'unu üretir.

Senaryo eşlemesi (Rust beşlisi → base-hermes ölçüm noktası):

  | Rust id            | base-hermes karşılığı                                   |
  | ------------------ | ------------------------------------------------------- |
  | tool_dispatch      | `tools.calls.handle_function_call` tam hattı (registry   |
  |                    | dispatch; kayıtlı bench_echo handler'ı; mock echo'nun    |
  |                    | karşılığı)                                              |
  | queue_tool_calls   | aynı hattı 10 worker-thread üzerinden paylaşan 1.000     |
  |                    | çağrı (base-hermes'in kendi eşzamanlı tool executor'ı    |
  |                    | da thread havuzuyla koşar; `_MAX_TOOL_WORKERS`)          |
  | queue_messages     | json.dumps/loads + `asyncio.Queue(maxsize=64)` pompası   |
  |                    | (Rust tarafının serde_json + bounded mpsc(64) pump'ının  |
  |                    | yığın-ilkel karşılığı; gateway platform pompası ağ       |
  |                    | bağlantısı ister → kullanılmaz)                          |
  | memory_recall      | `persistence/sqlite` FTS5 `search_messages` (200 tohum,  |
  |                    | 200 sorgu; Rust tarafının bellek-içi SQLite FTS5         |
  |                    | retrieval'ının karşılığı)                                |
  | dag_orchestration  | KARŞILIK YOK → ölçülmedi. base-hermes'te DAG/dalga       |
  |                    | zamanlayıcı bileşeni bulunmuyor; mevcut orkestrasyon     |
  |                    | (delegate_task alt ajan sürüsü) tam model çağrısı        |
  |                    | ağırlığında ve birim olarak karşılaştırılamaz            |
  |                    | (ms/cycle ≠ dk/batch). Kısmi karşılaştırma geçerlidir     |
  |                    | (docs/16 §3.3; tablo üreticisi `ölçülmedi` basar).        |

Offline disiplin: ölçülen hiçbir yol ağa çıkmaz (mock/loopback yok, sağlayıcı
çağrısı yok). Ortam kurulumu (bu betiğin venv'i) pip gerektirir; o, ölçümün
değil, inşanın parçasıdır (Rust tarafında cargo'nun crates.io erişimiyle aynı
statüde). Betik `HERMES_DISABLE_LAZY_INSTALLS=1` ile koşar (geç kurulum alt
süreçleri engellenir) ve `HERMES_HOME`'u geçici bir profile yönler (kullanıcı
gerçek `~/.hermes`'ine hiçbir şey yazılmaz).

Koşum (PowerShell):
    .\.venv-pybench\Scripts\python.exe scripts\py\bench_python_side.py
Çıktılar (docs/16 §3.5 adım 4):
    crates/hermes-runtime/benches/data/phase5-v1-tekcgu-python-classic.compare.json
    crates/hermes-runtime/benches/data/phase5-v1-tekcgu-python-classic.raw.json
"""
from __future__ import annotations

import argparse
import asyncio
import json
import math
import os
import platform
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

# ---------------------------------------------------------------------------
# Sabitler (Rust BenchParams::standard ile birebir örnek büyüklüğü)
# ---------------------------------------------------------------------------

DISPATCH_CALLS = 100
QUEUE_AGENTS = 10
QUEUE_CALLS_PER_AGENT = 100
MESSAGE_BATCHES = 10
MESSAGES_PER_BATCH = 1_000
RECALL_SEEDS = 200
RECALL_QUERIES = 200
QUEUE_BOUND = 64  # Rust pump_json_messages: mpsc::channel(64)

UNIT_MS_OP = "ms/op"
UNIT_MS_BATCH = "ms/batch"

# Minimal import-path bağımlılıkları (base-hermes uv.lock sürümleriyle pinli;
# tam ortam `python -m pm.build_env --source . --out .venv` ister — offline
# imkânsız olduğundan bu ölçüm betiği yalnız ölçülenecek modüllerin import
# zincirini kapatır. Tam liste scripts/py/requirements-pybench.txt).
REQUIRED_BOOT_NOTE = (
    "ortam: scripts/py/requirements-pybench.txt (minimal import zinciri; "
    "kurulum ölçüm yolu dışıdır, ölçülen tüm yollar ağsızdır)"
)


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def main_repo_root() -> Path | None:
    """Ana checkout kökü: git common-dir'ından (worktree, base-hermes'i ana
    repoda taşır — `/.gitignore`'lu referans klon burada checkout edilmez)."""
    import subprocess

    try:
        common = subprocess.run(
            ["git", "-C", str(repo_root()), "rev-parse", "--path-format=absolute", "--git-common-dir"],
            capture_output=True, text=True, check=True, timeout=10,
        ).stdout.strip()
    except Exception:
        return None
    candidate = Path(common).resolve().parent
    if (candidate / "base-hermes").is_dir():
        return candidate
    return None


def default_base_dir() -> Path:
    candidates = [repo_root() / "base-hermes"]
    main_root = main_repo_root()
    if main_root is not None:
        candidates.append(main_root / "base-hermes")
    for candidate in candidates:
        if (candidate / "tools" / "calls.py").is_file():
            return candidate
    return candidates[0]


# ---------------------------------------------------------------------------
# Yüzdelikler: nearest-rank (BENCHMARKS.md §1 madde 2 yöntemi)
# ---------------------------------------------------------------------------


def nearest_rank(samples: list[float], quantile: float) -> float:
    if not samples:
        raise ValueError("boş örnek kümesi")
    ordered = sorted(samples)
    rank = math.ceil(quantile * len(ordered))
    return ordered[rank - 1]


def percentiles(samples: list[float]) -> tuple[float, float, float]:
    return nearest_rank(samples, 0.50), nearest_rank(samples, 0.95), nearest_rank(samples, 0.99)


def mean(samples: list[float]) -> float:
    return sum(samples) / len(samples)


# ---------------------------------------------------------------------------
# Makine/yük meta'sı (docs/16 §5 yük dürüstlük kalıbının Python karşılığı)
# ---------------------------------------------------------------------------


def load_note() -> str:
    try:
        import psutil

        pids = psutil.pids()
        py = 0
        me = os.getpid()
        for pid in pids:
            try:
                name = psutil.Process(pid).name().lower()
            except Exception:
                continue
            if "python" in name:
                py += 1
        return f"yuk: toplam {len(pids)} süreç, python.x{py} adet (koşum başı örneği; bu süreç pid {me})"
    except Exception as exc:  # psutil yoksa dürüst not: sayılamadı
        return f"yuk: süreç sayımı yapılamadı ({exc.__class__.__name__})"


def machine_block() -> dict:
    machine = platform.machine().upper()
    arch = {"AMD64": "x86_64", "ARM64": "aarch64"}.get(machine, machine.lower())
    cores = os.cpu_count() or 1
    return {"os": platform.system().lower(), "arch": arch, "cores": cores}


def iso_utc() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


# ---------------------------------------------------------------------------
# base-hermes bağlantısı (salt-okunur import; hiçbir dosyasına yazma yok)
# ---------------------------------------------------------------------------


class BaseHermes:
    """base-hermes import hattını geçici HERMES_HOME ile kurar."""

    def __init__(self, base_dir: Path) -> None:
        self.base_dir = base_dir
        self.home = Path(tempfile.mkdtemp(prefix="hermes-pybench-home-"))
        os.environ["HERMES_HOME"] = str(self.home)
        # Geç kurulum alt süreçlerini engelle (tests/_fixtures'taki fence ile aynı
        # amaç): ölçüm sırasında hiçbir çocuk süreç kurulmamalı.
        os.environ["HERMES_DISABLE_LAZY_INSTALLS"] = "1"
        # terminal arka planı: local (ağ/uzak backend yok).
        os.environ.setdefault("TERMINAL_ENV", "local")
        sys.path.insert(1, str(base_dir))
        os.chdir(base_dir)  # base-hermes rölatif kaynakları için (salt-okunur okuma)

        import logging

        logging.basicConfig(level=logging.ERROR)  # ölçüm penceresini sakin tut

        started = time.perf_counter()
        from tools.registry import registry
        from tools import schemas
        from tools.calls import handle_function_call

        schemas.discover_builtin_tools()
        self._registry = registry
        self._handle = handle_function_call
        self.import_seconds = time.perf_counter() - started

        self._register_bench_echo()

    def _register_bench_echo(self) -> None:
        """Mock echo'nun karşılığı: registry'e kayıtlı, auto-onay uygulanmış ucuz araç.

        Rust tarafı `MockTool::echo()`'u taze bir registry'e kaydedip tam executor
        hattından geçirir; Python tarafı aynı işlemi `registry.register` +
        `handle_function_call` (coerce → alias → bridge → middleware → guard →
        dispatch → normalize) hattıyla yapar.
        """
        import json as _json

        self._registry.register(
            name="bench_echo",
            toolset="safe",
            schema={
                "name": "bench_echo",
                "description": "bench echo tool (ölçüm hattı için kaydedildi)",
                "parameters": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                },
            },
            handler=lambda args, **kw: _json.dumps({"echo": args.get("text", "")}),
        )

    def dispatch_once(self, text: str, call_id: str) -> str:
        return self._handle("bench_echo", {"text": text}, tool_call_id=call_id)


# ---------------------------------------------------------------------------
# Senaryo 1: tool_dispatch — tek çağrı, tam hattı (ms/op)
# ---------------------------------------------------------------------------


def bench_tool_dispatch(base: BaseHermes, calls: int) -> list[float]:
    warm = min(20, calls)
    for i in range(warm):  # ilk keşif/plugin discovery ölçüm dışı
        base.dispatch_once("warm", f"warm-{i}")
    samples: list[float] = []
    for i in range(calls):
        at = time.perf_counter()
        result = base.dispatch_once("dispatch", f"bench-{i}")
        elapsed_ms = (time.perf_counter() - at) * 1_000.0
        if '"echo"' not in result:
            raise RuntimeError(f"dispatch beklenmedik sonuç: {result[:120]}")
        samples.append(elapsed_ms)
    return samples


# ---------------------------------------------------------------------------
# Senaryo 2: queue_tool_calls — paylaşımlı hatta 10 paralel agent (ms/op + op/s)
# ---------------------------------------------------------------------------


def bench_queue_tool_calls(base: BaseHermes, agents: int, calls_per_agent: int) -> tuple[list[float], float]:
    from concurrent.futures import ThreadPoolExecutor

    def agent_loop(agent: int) -> list[float]:
        samples: list[float] = []
        for i in range(calls_per_agent):
            at = time.perf_counter()
            result = base.dispatch_once("queue", f"bench-{agent}-{i}")
            samples.append((time.perf_counter() - at) * 1_000.0)
            if '"echo"' not in result:
                raise RuntimeError(f"queue dispatch beklenmedik sonuç: {result[:120]}")
        return samples

    started = time.perf_counter()
    with ThreadPoolExecutor(max_workers=agents) as pool:
        per_agent = list(pool.map(agent_loop, range(agents)))
    total_secs = time.perf_counter() - started
    samples = [s for chunk in per_agent for s in chunk]
    return samples, len(samples) / total_secs


# ---------------------------------------------------------------------------
# Senaryo 5: queue_messages — json + bounded asyncio.Queue pompası (ms/batch)
# ---------------------------------------------------------------------------


async def _pump_json_messages(messages: int) -> int:
    queue: asyncio.Queue[str] = asyncio.Queue(maxsize=QUEUE_BOUND)

    async def producer() -> None:
        for seq in range(messages):
            payload = json.dumps({"seq": seq, "payload": "mesaj-gövdesi"}, ensure_ascii=False)
            await queue.put(payload)

    async def consumer() -> int:
        handled = 0
        for _ in range(messages):
            line = await queue.get()
            value = json.loads(line)
            if "seq" in value:
                handled += 1
        return handled

    producer_task = asyncio.create_task(producer())
    handled = await consumer()
    await producer_task
    return handled


def bench_queue_messages(batches: int, messages_per_batch: int) -> tuple[list[float], float]:
    # Tek event loop, bütün batch'ler onun üstünde: loop kurma/yıkma maliyeti
    # örnek dışı kalır (Rust tarafında da ambient tokio runtime örnek dışıdır;
    # ölçülen op, kanal+görev kurulumuyla pompayı içerir).
    samples: list[float] = []
    pumped = 0
    loop = asyncio.new_event_loop()
    try:
        loop.run_until_complete(_pump_json_messages(50))  # tek küçük ısınma pompası (ölçüm dışı)
        started = time.perf_counter()
        for _ in range(batches):
            at = time.perf_counter()
            pumped += loop.run_until_complete(_pump_json_messages(messages_per_batch))
            samples.append((time.perf_counter() - at) * 1_000.0)
        total_secs = time.perf_counter() - started
    finally:
        loop.close()
    return samples, pumped / total_secs


# ---------------------------------------------------------------------------
# Senaryo 8 tohumu: memory_recall — persistence/sqlite FTS5 retrieval (ms/op)
# ---------------------------------------------------------------------------


def bench_memory_recall(base: BaseHermes, seeds: int, queries: int) -> list[float]:
    from persistence import ProfileScope
    from persistence.conversation.messages import NewMessage
    from persistence.conversation.sessions import NewSession
    from persistence.sqlite import SQLiteBackend

    store_dir = base.home / "profiles" / "bench"
    store_dir.mkdir(parents=True, exist_ok=True)
    scope = ProfileScope(profile_dir=store_dir, name="bench")
    backend = SQLiteBackend({scope.hermes_home_key: store_dir / "state.db"})
    try:
        store = backend.open(scope)
        store.sessions.create(NewSession("s-pybench", "cli", model="bench-model"))
        # Tohum: Rust seed_episodes ile aynı içerik deseni (geniş + dar sorgu
        # sınıflarını taşıyan deterministik episode metinleri). Tohumlama
        # örneklenmez (Rust tarafında da seed ölçüm dışıdır).
        epoch = 1_767_225_600.0  # 2026-01-01T00:00:00Z
        for index in range(seeds):
            store.messages.append("s-pybench", NewMessage(
                role="user",
                content=f"deploy pipeline adım {index} çarşamba günü çalışıyor not {index}",
                timestamp=epoch + index + 1,
            ))
        search = store.search

        warm = min(5, queries)
        for i in range(warm):  # indeks/plan ısınması
            search.search_messages("deploy pipeline", limit=5)

        samples: list[float] = []
        for index in range(queries):
            # Rust ile aynı sorgu dönüşü: her 3 örnekte bir geniş, aksi halde dar.
            query = "deploy pipeline" if index % 3 == 0 else f"adım {index}"
            at = time.perf_counter()
            hits = search.search_messages(query, limit=5)
            elapsed_ms = (time.perf_counter() - at) * 1_000.0
            if not hits:
                raise RuntimeError(f"recall senaryosu boş sonuç döndürdü ({query})")
            samples.append(elapsed_ms)
        return samples
    finally:
        backend.close()


# ---------------------------------------------------------------------------
# Protokol çıktısı
# ---------------------------------------------------------------------------


def scenario_row(
    sid: str,
    unit: str,
    samples: list[float],
    *,
    throughput: float | None = None,
    lower_is_better: bool = True,
) -> dict:
    p50, p95, p99 = percentiles(samples)
    row = {
        "id": sid,
        "unit": unit,
        "samples": len(samples),
        "p50": p50,
        "p95": p95,
        "p99": p99,
        "mean": mean(samples),
        "lower_is_better": lower_is_better,
    }
    if throughput is not None:
        row["throughput_ops_per_sec"] = throughput
    return row


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", type=Path, default=None, help="base-hermes kökü (varsayılan: <repo>/base-hermes)")
    parser.add_argument("--out-dir", type=Path, default=None,
                        help="çıktı dizini (varsayılan: crates/hermes-runtime/benches/data)")
    parser.add_argument("--prefix", default="phase5-v1-tekcgu-python-classic",
                        help="çıktı dosya ad öneki")
    parser.add_argument("--brief", action="store_true", help="duman ölçeği (CI/test)")
    args = parser.parse_args()

    base_dir = (args.base or default_base_dir()).resolve()
    if not (base_dir / "tools" / "calls.py").is_file():
        print(f"HATA: base-hermes bulunamadı: {base_dir}", file=sys.stderr)
        return 2
    out_dir = (args.out_dir or (repo_root() / "crates" / "hermes-runtime" / "benches" / "data")).resolve()

    dispatch_calls, queue_agents, queue_calls = DISPATCH_CALLS, QUEUE_AGENTS, QUEUE_CALLS_PER_AGENT
    batches, per_batch, seeds, queries = MESSAGE_BATCHES, MESSAGES_PER_BATCH, RECALL_SEEDS, RECALL_QUERIES
    if args.brief:
        dispatch_calls, queue_agents, queue_calls = 20, 4, 25
        batches, per_batch, seeds, queries = 3, 200, 60, 30

    print(f"base-hermes: {base_dir}")
    base = BaseHermes(base_dir)
    print(f"import/keşif: {base.import_seconds:.1f} s (ölçüm dışı)")

    # --- klasik beşli karşılıkları ----------------------------------------
    print("1/4 tool_dispatch koşuyor...")
    dispatch_samples = bench_tool_dispatch(base, dispatch_calls)
    time.sleep(0.5)

    print("2/4 queue_tool_calls koşuyor...")
    queue_samples, queue_throughput = bench_queue_tool_calls(base, queue_agents, queue_calls)
    time.sleep(0.5)

    print("3/4 queue_messages koşuyor...")
    msg_samples, msg_throughput = bench_queue_messages(batches, per_batch)
    time.sleep(0.5)

    print("4/4 memory_recall koşuyor...")
    recall_samples = bench_memory_recall(base, seeds, queries)

    scenarios = [
        scenario_row("tool_dispatch", UNIT_MS_OP, dispatch_samples),
        scenario_row("queue_tool_calls", UNIT_MS_OP, queue_samples,
                     throughput=queue_throughput, lower_is_better=False),
        scenario_row("queue_messages", UNIT_MS_BATCH, msg_samples,
                     throughput=msg_throughput, lower_is_better=False),
        scenario_row("memory_recall", UNIT_MS_OP, recall_samples),
    ]

    notes = "; ".join([
        REQUIRED_BOOT_NOTE,
        load_note(),
        f"interpreter: {platform.python_implementation()} {platform.python_version()} (default derleme, GIL açık)",
        "HERMES_HOME: geçici profil (kullanıcı gerçek ~/.hermes'ine yazılmadı)",
        "HERMES_DISABLE_LAZY_INSTALLS=1 (geç kurulum alt süreçleri engelli)",
        "dag_orchestration ölçülmedi: base-hermes'te DAG/dalga zamanlayıcı yok (bkz. betik docstring eşleme tablosu)",
        f"SQLite journal_mode=DELETE (3.50.4 WAL-reset uyarısı; embedded runtime eski)",
        f"base-hermes salt-okunur import: {base.import_seconds:.1f} s keşif, örnek dışı",
    ])

    protocol = {
        "schema": "hermes-bench-compare/v1",
        "side": "python",
        "generated_at_utc": iso_utc(),
        "profile": f"CPython {platform.python_version()}, default",
        "machine": machine_block(),
        "notes": notes,
        "scenarios": scenarios,
    }

    raw = {
        "schema": "hermes-bench-raw-samples/v1",
        "side": "python",
        "generated_at_utc": protocol["generated_at_utc"],
        "params": {
            "dispatch_calls": dispatch_calls,
            "queue_agents": queue_agents,
            "queue_calls_per_agent": queue_calls,
            "message_batches": batches,
            "messages_per_batch": per_batch,
            "recall_seeds": seeds,
            "recall_queries": queries,
            "queue_bound": QUEUE_BOUND,
        },
        "scenarios": {
            row["id"]: {"samples": s}
            for row, s in zip(scenarios, [dispatch_samples, queue_samples, msg_samples, recall_samples])
        },
    }

    out_dir.mkdir(parents=True, exist_ok=True)
    protocol_path = out_dir / f"{args.prefix}.compare.json"
    raw_path = out_dir / f"{args.prefix}.raw.json"
    protocol_path.write_text(json.dumps(protocol, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    raw_path.write_text(json.dumps(raw, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    print(f"protokol: {protocol_path}")
    print(f"ham örnekler: {raw_path}")
    for row in scenarios:
        tp = row.get("throughput_ops_per_sec")
        tail = f" | {tp:.0f} op/s" if tp else ""
        print(f"  {row['id']:>18} n={row['samples']:>4}  p50={row['p50']:.3f}  p95={row['p95']:.3f}  p99={row['p99']:.3f}{tail}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
