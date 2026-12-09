//! `hermes` ikilisi giriş noktası.
//!
//! Tüm CLI yüzeyi (komutlar, help, hata/exit kod sözleşmesi, doctor)
//! `hermes_runtime::cli` modülünde yaşar — böylece davranışın tamamı
//! çevrimdışı test edilebilir (Phase 5 N beta kalite kapısı). Bu dosya yalnız
//! tokio çalışma zamanını kurar, CLI'yi koşturur ve exit koduyla çıkar.

#[tokio::main]
async fn main() {
    let code = hermes_runtime::cli::run(std::env::args_os()).await;
    std::process::exit(code);
}
