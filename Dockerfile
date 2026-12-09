# HERMES RUST — release konteyner imajı (multi-stage)
#
# Yapı (EKSIKLER-FAZ5 §K): rust builder → debian-slim runtime.
# Hedef triple bilinçli olarak linux-GNU'dur (glibc): hedef musl DEĞİL —
# workspace rusqlite/SQLite shared C derlemesi ve tool zinciri Debian
# ailesiyle hizalıdır (bkz. docs/18-docker.md "glibc notu").
#
# Manuel koşum (özet; ayrıntı docs/18-docker.md):
#   docker build -t hermes-agent:local .
#   docker run --rm hermes-agent:local --version
#   docker compose up hermes-serve
#
# Not: `cargo build --release` workspace kökünde koşar; ikili
# /workspace/target/release/hermes altında üretilir ve yalnız o dosya
# runtime aşamasına taşınır (imaj boyutu ~100 MB bandında kalır).

# ---------------------------------------------------------------------------
# Aşama 1 — builder: tüm workspace'i release profilde derler.
# ---------------------------------------------------------------------------
FROM rust:1-bookworm AS builder

WORKDIR /workspace

# Bağımlılık katmanı önbelleği: önce manifest'ler, sonra kaynak. Manifest
# değişmedikçe Docker katman önbelleği `cargo fetch`/check adımını atlar.
# Cargo.lock içerik bağlamından gelir (repoda izlenir; CI'da reproducible
# derleme için kullanılır — bu dosyanın commit edilmesi K kuralı gereği
# bu repoya ait DEĞİLDİR; burada yalnız derleme girdisi olarak okunur).
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates

# Derleme: yalnız kompozisyon kökünden `hermes` ikilisi hedeflenir
# (`-p hermes-runtime --bin hermes`); 34 crate'in tamamı bağımlılık olarak
# yine de derlenir çünkü runtime onları içerir.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/workspace/target \
    cargo build --release -p hermes-runtime --bin hermes && \
    cp target/release/hermes /workspace/hermes-staged

# ---------------------------------------------------------------------------
# Aşama 2 — runtime: debian-slim; yalnız ikili + örnek config taşınır.
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

# ca-certificates: https upstream'e (OpenAI-uyumlu uçlar) giden TLS için
# gerekir. curl: /healthz yoklaması + konteyner içi tanılama kolaylığı.
# sqlite3 kurulMAZ: rusqlite bundled SQLite ile statik derlenir (çalışma
# zamanında ek .so beklenmez).
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

# Root yetkisiyle yazılan ikili/config, hermes kullanıcısına devredilir.
COPY --from=builder /workspace/hermes-staged /usr/local/bin/hermes
COPY hermes.toml.example /opt/hermes/hermes.toml.example

# root ÇALIŞTIRMAZ: salt-okunur ikili + yazılabilir çalışma dizini.
# Checkpoint'ler /workspace/.hermes altına yazılır; bu dizin compose'da
# adlandırılmış volume'a bağlanır (bkz. docker-compose.yml).
RUN useradd --create-home --shell /usr/sbin/nologin hermes \
    && mkdir -p /workspace/.hermes \
    && chown -R hermes:hermes /workspace /opt/hermes

USER hermes
WORKDIR /workspace

# Varsayılan davranış: API sunucusu. Konteyner içinde loopback (127.0.0.1)
# dinlemek dış dünyaya KAPALI olur; port eşlemesinin çalışması için bind
# adresi 0.0.0.0'dır. Güvenlik sınırları compose/ENV ile verilir:
# HERMES_API_TOKEN set edilmezse sunucu dev modunda (auth yok) açılır —
# prodüksiyonda token ZORUNLUDUR (bkz. docs/18-docker.md güvenlik notu).
# Checkpoint sözleşmesi (koda bakıldı): `HERMES_DB` doluysa SQLite store,
# yoksa config `checkpoint_dir` (varsayılan `.hermes/checkpoints`, WORKDIR'e
# göreli). Konteynerde WORKDIR /workspace olduğundan varsayılan dizin
# /workspace/.hermes/checkpoints olur; compose bu yolu adlandırılmış
# volume'a bağlar. SQLite yolu istenirse `HERMES_DB` env'i ile geçilir.
EXPOSE 4096
ENTRYPOINT ["/usr/local/bin/hermes"]
CMD ["serve", "--bind", "0.0.0.0:4096"]
