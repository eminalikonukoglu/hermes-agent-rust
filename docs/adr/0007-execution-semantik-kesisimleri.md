# ADR 0007 — Execution semantik kesişimleri: dalga bütçesi, steer güvenli noktası, background delegation iptali, claim yenileme

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** docs/03 §13 (soru 3), docs/05 §13 (Q1, Q7, Q9), docs/09 §9, §16 (soru 5), base-hermes `tools/AGENTS.md` (Delegation), agent invariants (`/steer`) · **Ajan:** #1 (çapraz sözleşme)

## Bağlam

Agent Engine (Ajan #3), Tool Engine (Ajan #5) ve Multi-Agent Engine (Ajan #9) tasarım dokümanları dört ortak açık soruyu "ortak ADR gerekli" notuyla kapatmıştı. Üçü de aynı çalışma zamanı olaylarının (paralel dalga, kullanıcı müdahalesi, iptal, uzun çağrı) aynı sınırlarına dokunur; kararı her crate kendi başına alırsa semantik ikiye bölünür. base-hermes parity referansları: `/steer` tek istisnalı rol alternasyonu kuralı, "hard-interrupt yalnız aktif çocukları kapatır, background birimleri kasıtlı olarak hayatta bırakır" delegation kuralı ve kanban/claim kira (lease) disiplini.

## Karar

**1. Paralel dalga bütçe aşımı → dalga başına rezervasyon + `deferred_until` erteleme.**
Tool Scheduler, dalga (wave) planlarken turn bütçesinden (char/token) **dalga başına rezervasyon** ayırır; dalga yalnız rezervasyonu karşılayabileceği kanıtlanan çağrılarla kurulur. Rezervasyona sığmayan çağrılar **çalıştırılmaz**: normalizasyon katmanı onlara `deferred_until: <sonraki round/başvuru işareti>` taşıyan bir tool-result yazar (docs/05 Q1'in önerdiği feedback kanalı), böylece model sıralamanın değiştiğini öğrenir ve çağrıyı bir sonraki turda yeniden ister. Koşmakta olan dalga bütçe doldu diye ortadan kesilmez; kapatma kuralı en-küçük/en-eski-önce tamamlamadır (docs/05 Q9). Ertelenen çağrının `deferred_until` satırı persist-before-execute disiplinine tabidir (kalıcıdır, kaybolmaz).

**2. Steer güvenli noktası → yalnızca tool round sınırı.**
`/steer` girdisi yalnız **tool round'ları arasındaki sınıfta** kabul edilir (kohort içi değil, API çağrısı ortası değil — docs/03 soru 3'ün önerisi karara bağlandı). Sınıfta girdi, tool sonuçlarından sonra **ayrı bir user satırı** olarak akışa girer: `assistant(tool_calls) → tool* → user` dizilimi her provider yolunda legaldir (rol alternasyonu korunur) ve girdi asla kalıcı bir tool satırına yapıştırılmaz (divergence koruması). Round içinde gelen steer, bir sonraki round sınırına kadar kuyruğa alınır; acil durdurma steer değildir ve ayrı `InterruptHandle`/cancel yolundan yürür. Turn içinde hiçbir round sınırı yoksa (uzun tek API çağrısı) steer biriktirilir, dönen anda uygulanır.

**3. Background delegation × turn cancellation → kalıcı delegation ana turn iptalinden bağımsızdır.**
`delegate_task(background)` çağrısının kendisi iptal edilebilir; ancak **başlatılmış background çocuk birimi, ana turn'in iptalinden etkilenmez** (base-hermes parity: hard-interrupt yalnız `_active_children`'ı kapatır, background'u bilinçli hayatta bırakır). Mekanizma: background çocuk, spawn eden turn'in `CancellationToken`'ından türetilmez; kendi kök token'ını (oturum/swarm kökünden) alır — token ağacı cascade'i turn düzeyinde bağlanmaz. Background birimleri yalnızca **açık `CancelScope`** ile kapanır: `CancelScope::One(agent_id)` (arayüz iptali), `Subtree(agent_id)` veya `Swarm`/`Runtime` (docs/09 §9 enum'u). Tool Engine tarafında bu, scheduler plan modunda `Detached` etiketi olarak ifade edilir: detached çağrının cleanup hook'u turn teardown'ına değil, kendi yaşam döngüsü sahibine bağlıdır. Kalıcılık (runtime restart'ına dayanma) docs/09'un `durable: true` seçeneğiyle scheduler job store'a yazılan işler içindir; default background birim süreç-içi kalır ama turn'ünden bağımsız yaşar.

**4. Claim yenileme (claim renew) → uzun çağrıda otomatik uzatma, üst sınır parent bütçesi.**
Tool Engine dispatch, koşan bir çağrı boyunca çağrının tuttuğu claim kiralarını (docs/09 §8 `ClaimRegistry::renew`) **çağrı deadline'ına göre otomatik uzatır**: her uzatma en az `min(çağrı deadline'ı, mevcut TTL + heartbeat aralığı)` değerini hedefler (docs/09 soru 5'in önerdiği yarış çözümü karara bağlandı). Uzatmanın **üst sınırı parent bütçesidir** — parent agent'ın kalan wall-clock/token bütçesi kira süresini kırpabilir; bütçe tükenirse kira bütçe ile aynı anda biter ve çağrı `Cancelled(BudgetExhausted)` ile kapanır. Böylece (a) uzun terminal/browser çağrısı çalışırken claim'in aradan düşmesi (yanlış "stale owner" reclaim'ı) engellenir, (b) ama ölü/bir kez çalışamayan agent'ın kiraları da sonsuza dek yenilenemez — heartbeat watchdog'u (docs/09 §11, 3 eksik heartbeat ≈ 45 s) ayrıdır ve agent gerçekten öldüyse kira TTL'i içinde geri kazanılır.

## Sonuçlar

- **Pozitif:** Dört kesişim tek yerde tanımlandı; üç crate (agent/tools/multiagent) Phase 1-3 implementasyonlarında aynı semantiği uygular, çapraz doküman tartışması kapanır.
- **Pozitif:** `deferred_until` bütçe aşımını sessiz veri kaybına değil, modele geri bildirime çevirir; paralellik kazancını (docs/05'in ana gerekçesi) korur.
- **Pozitif:** Steer kuralı, kutsal rol-alternasyon invaryantını tip düzeyinde uygulanabilir tek güvenli noktaya indirger; testler (`assistant(tool_calls) → tool → user` fixture'ları) doğrudan bu sözleşmeye bağlanır.
- **Negatif:** Dalga başına rezervasyon, bütçe tahmini hatası halinde alt-doldurma (gereksiz erteleme) yapabilir; tahmin iyileştirme (running-mean) Phase 4 profiling kalemidir.
- **Negatif:** Background'un turn'den bağımsızlığı, kullanıcı için "durdu sandım, hâlâ çalışıyor" algısı yaratabilir; yüzeysel yüzeylerde (CLI/TUI) açık durum raporlama zorunlu kılınır (docs/09 progress/heartbeat event'leri).
- **Açık:** `deferred_until` işaretinin tel formatı (tool-result JSON alanı) v1'de provider şemalarına göre sabitlenir; claim uzatma frekansı (her heartbeat mi, sadece deadline yaklaşınca mı) Phase 3'te ölçülür.
