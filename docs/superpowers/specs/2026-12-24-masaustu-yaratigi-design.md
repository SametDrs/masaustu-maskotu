# Masaüstü Maskotu: Kısa Tasarım

## Amaç
Samet, Claude Code ya da Antigravity (agy) çalışırken video izleyip dalıyor; işin bittiğini ya da onay beklendiğini fark etmiyor. Maskot bunu fark ettirir.

## Kapsam
- Windows 11. Dört kaynak: Claude Code CLI, Claude masaüstü uygulaması (yerel Code oturumları), agy CLI, Antigravity masaüstü uygulaması.
- Ekranda tek ortak maskot durur; uyarı hangi ajandansa onun maskotu görünür (2026-12-25, eskiden ajan başına bir maskottu). Sıra (Samet onayladı): 1. aşama Claude Code CLI ve masaüstü, 2. aşama agy CLI ve masaüstü.
- İlk sürümde yok: panel (0.4.0'da oturum kartı geldi), geçmiş, bu dördü dışında ajan desteği, bulut oturumları, dosya bırakma, proje başına ayrı maskot.
- Başarısızlık ölçütü: dalmışken yine fark edilmemesi ya da gereksiz yere rahatsız etmesi.

## Davranış
| Durum | Maskot |
|---|---|
| Oturum yok | Uyur |
| Çalışıyor | Görev çubuğunun üstünde yavaşça gezer |
| Onay ya da cevap bekliyor | 0 sn: balon. 10 sn: ekran ortası ve kısa ses. 30 sn: videoyu duraklatır. Aradaki tavırlar "Sinirlenme" bölümünde |
| İş bitti | 0 sn: balon. 10 sn: ekran ortası ve kısa ses. Sonraki tavırlar onaydakiyle aynı. Videoya dokunmaz |
| Hata verdi | Sersem yüz ve kırmızı `×`. Süreler "İş bitti" ile aynı. Videoya dokunmaz |

- Oturumun penceresi (terminal ya da masaüstü uygulaması) zaten öndeyse dürtmez.
- O pencereye dönmek "gördü" sayılır: dürtme kesilir. Maskotun duraklattığı video cevapla devam eder (bkz. "Videoya dönüş").
- Öndeki pencere tam ekransa maskot çalışırken, boştayken ve uyarı görüldükten sonra gizlenir. Onay, soru, hata ya da bitiş uyarısı varsa görünür: alt kenardan yürüyerek girer, uyarı bitince aynı yoldan çıkar.
- **Ben açana kadar gizle** seçiliyse uyarıda da görünmez (0.8.0), bkz. "Daha az rahatsızlık".
- Maskota tıklamak dürtmeyi susturur ve oturumun penceresini öne getirir. Uyarının balonuna tıklamak da aynıdır (0.8.0).
- Sağ tık küçük bir menü açar (0.8.0), bkz. "Sağ tık menüsü ve balon".
- Uyarı 3 dakika ertelenebilir (0.8.0), bkz. "Daha az rahatsızlık".
- Birden çok oturumda onay bekleyen öne geçer; balonda proje adı ve onay isteyen araç yazar: `sbypass: Bash onayı bekliyor (+1)`. `+1`, uyarısı görülmemiş diğer oturumların sayısıdır. Komut metni gösterilmez. Aynı projede birkaç oturum varsa ad "Oturum kartı" bölümündeki gibi ayırt edilir.
- Onayda `!`, soruda `?` işareti çıkar.

## Ortaya yürüme animasyonu
- 10 sn kademesinde maskot ortaya ışınlanmaz: durduğu yerden ekranın ortasına kesintisiz ilerler ve yol boyunca 96 px'ten 256 px'e büyür.
- Claude maskotu adım adım sallanarak yürür. Havai yay çizerek süzülür. Gittiği yöne hafifçe eğilir.
- Varınca cama vurma hareketi yapar, ses o anda çıkar.
- "Gördü" sayılınca aynı yolu yürüyerek yerine döner. Yoldayken görülürse oradan geri döner.
- Windows'ta animasyonlar kapalıysa yürüme yerine yumuşak geçiş kullanılır.

## Yaklaşımlar
1. **Hook'lar + yerel Tauri uygulaması (seçilen):** Olaylar anında ve kesin gelir. Bedeli, `settings.json` dosyasına hook eklemek.
2. **Transcript dosyalarını izlemek:** Ayara dokunmaz, ama onay anını güvenilir göstermez.
3. **Yalnızca Windows bildirimi:** En kolayı, ama video izlerken kolay kaçar.

## Teknik kararlar
- Tauri + Rust; şeffaf, hep üstte pencere. Maskot, açık kart, açık menü ve işe yarayan balon dışında tıklamayı geçirir.
- Pencere her zaman araç penceresidir (`WS_EX_TOOLWINDOW`). Ekranı kapladığı için, tıklama alırken tarayıcı onu örtü sayıp alttaki videoyu dondurabiliyordu.
- Hook'lar yalnızca `127.0.0.1` üzerindeki uygulamaya gider, kısa timeout ile. Uygulama kapalıyken Claude Code'u engellemez.
- Claude hook'ları `command` türündedir ve `--claude-olay` ile uygulamanın kendi ileticisini çalıştırır (Samet'in isteği, 2026-12-26). Eski `http` hook'ları uygulama kapalıyken her olayda `ECONNREFUSED` hatası gösteriyordu. İletici hiçbir şey yazdırmaz, her durumda `0` ile çıkar. Eski hook'lar **Yeniden kur** ile yerinde değiştirilir; o zamana kadar çalışmayı sürdürür, ayarlar da uyarır (bkz. "Bağlantı sağlığı").
- Olay kanalı (0.8.1): aynı bilgisayardaki başka bir kullanıcı portu uygulamadan önce açabilir ya da ona bağlanabilir. İletici bağlandıktan sonra, tek bayt yazmadan, karşı ucun sürecini Windows'a sorar: aynı kullanıcının ve kendi programının değilse, ya da emin olunamazsa hiçbir şey göndermez. Uygulama da yalnızca aynı kullanıcının süreçlerinden gelen olaya inanır, gövdeyi ondan sonra okur; ötekilere de `200 {}` döner. Uygulama açılırken bilgisayarın saati geri alınırsa ileticiler ona inanmaz: en çok 2 saniye bekler, yetmezse kendini bir kez yeniden başlatır. Kurulu iletici geliştirme derlemesiyle konuşmaz, geliştirme derlemesinin hook'u kendi yolundan kurulur.
- Araca verilen içerik iletilmez ve saklanmaz, yerine SHA-256 özeti gider (0.8.1); yalnızca aynı istek mi diye karşılaştırılır. Eski `http` hook'larının gönderdiği içerik gelince özetlenir.
- Gövde en çok 32 MB, aynı anda en çok 32 bağlantı, bağlantı başına 5 saniye (0.8.1). En çok 128 oturum tutulur. Dolunca önce söyleyecek sözü olmayan (boşta ya da görülmüş) oturum silinir, onay bekleyen en sona kalır. 32'den çok oturumu olan süreç taşkın sayılır ve önce kendi oturumlarını kaybeder.
- Olaylar: `UserPromptSubmit`, `PermissionRequest`, `PreToolUse` (`AskUserQuestion`), `PostToolUse`, `Stop`, `StopFailure`, `Interrupt`, `SessionEnd`.
- Diğer araçların başlaması ayrı bir `PreToolUse` hook'uyla duyulur (0.7.0): eşleyicisi `^(?!AskUserQuestion$).*`, `async: true` olduğu için Claude'u bekletmez. Bu yüzden olay geç, sırası karışık ya da hiç gelmeyebilir; başlama ile bitiş `tool_use_id` ile eşleşir. Alt ajanın araç başlaması uygulamaya iletilmez.
- Auto modun reddettiği araç için `PostToolUse` gelmez; bitişi `PermissionDenied` ile duyulur (0.7.0, `async: true`). İletici hiçbir karar döndürmez, red nedenini ve komutu iletmez.
- `PreToolUse` altındaki iki hook eşleyicisine bakılarak ayırt edilir. Araçlarınki `async` değilse ayarlar "Eksik ya da eski" der, **Yeniden kur** yerinde düzeltir.
- Otomatik açılış (Samet'in kararı, 2026-12-25): Claude oturumu açılınca ya da sürdürülünce `SessionStart` command hook'u `--baslat` ile maskotu başlatır. Zaten açıksa yalnızca yeni oturumu bildirir.
- Otomatik kapanış (Samet'in isteği, 2026-12-26): son Claude ya da agy süreci bitince uygulama yaklaşık 3 saniye sonra kapanır. Süreçlere bakılır, `SessionEnd` olayına değil: terminal kapatılınca o olay gelmeyebilir, `/clear` ise oturumu kapatmadan gönderir. Görülmemiş "bitti" uyarısı (ertelenmiş olsa da) ve açık ayarlar penceresi kapanmayı bekletir. Maskot **Ben açana kadar gizle** ile gizliyken "bitti" uyarısı bekletmez (0.8.0): kimse göremeyeceği için uygulama hiç kapanmazdı. Elle açılan uygulama hiç oturum görmediyse açık kalır. Açılışta terminallerde çalışan oturumlar da sayılır.
- `Stop` geldiğinde `background_tasks` içinde alt ajan gibi süren bir iş varsa "bitti" denmez. Yalnızca komut (`shell`) ya da izleyici (`monitor`) varsa denir (0.8.0, Samet'in kararı, 2026-12-26): `npm run dev` gibi hiç bitmeyen bir komut yüzünden oturum hiç "bitti" demiyordu. Karşılığında arka planda test ya da derleme sürerken de "bitti" denir. Türü bilinmeyen iş bekletir.
- Mevcut hook'lar korunur; `settings.json` değişmeden önce yedeklenir ve Samet'in onayı alınır.
- Her dosyanın en yeni 5 yedeği tutulur (0.8.1), çünkü yedekte gizli bilgi kalabilir. Yalnızca adı `<dosya>.yedek-<tarih-saat>` kalıbına tam uyanlar, dosya başarıyla yazıldıktan sonra silinir; başka hiçbir şeye dokunulmaz. Yazılan dosya ve yedeği, eskisinin erişim izinlerini korur. Eskisinin izinleri klasörün vereceğinden farklıysa ve aktarılamıyorsa hiçbir şey yazılmaz, hata gösterilir: yedek ya da yeni dosya eskisinden daha açık olmamalı. İzin tutmayan diskte bu denetim yoktur.
- Sayfalar (0.8.1): paketteki sayfalarda içerik güvenlik ilkesi (CSP) vardır; betik ve stil yalnızca paketten, görsel paketten ya da `blob:` adresinden gelir, dışarıya bağlanılmaz. `npm run tauri dev` sayfaları Vite'tan aldığı için orada geçerli değildir. Her pencere Tauri'nin yalnızca kullandığı komutlarına izinlidir.
- Video duraklatma: Windows medya oturumu API'si.

## agy kaynağı
0.3.0, deneysel. Samet istedi (2026-12-25). Kararlar Gemini Neon ve Opus 5.6'nın eleştirisiyle verildi; ölçümler `docs/denemeler.md` içinde.

- Hook dosyası: `~/.gemini/config/hooks.json`; belgeye göre CLI ve masaüstü uygulaması ikisi de okur. Yalnızca `command` hook var. Olayı uygulamanın kendi programı iletir: `masaustu-yaratigi.exe --agy-olay`.
- İletici yalnızca gözlemler: hiçbir şey yazdırmaz ve her durumda `0` ile çıkar. Boş çıktı "görüşüm yok" demektir; karar (`allow`, `ask`, `deny`, `auto_approve`, `continue`) asla dönmez. Uygulama kapalıysa hemen çıkar, toplam 1 saniyeyi aşmaz.
- İletici yalnızca gereken alanları `127.0.0.1` üzerindeki `/agy` adresine yollar: olay adı, oturum kimlikleri, klasör, araç adı, bitiş bilgisi, turdaki model çağrısının sırası (`invocationNum`), durum satırından onay ve boşta bilgisi, agy'nin süreç kimliği. İstem metni, araç içeriği, e-posta ve konuşma dosyası yolu okunup atılır; saklanmaz.
- Olaylar: `PreInvocation` (çalışıyor), `ask_question` için `PreToolUse` ve `PostToolUse` (soru, cevap), `Stop`. Araç süzgeci olmayan hook kurulmaz.
- `invocationNum: 0` turun ilk model çağrısıdır (agy'nin kendi hook belgesi; 0 ile başladığı denemede de görüldü): önceki turun bitişi hiç duyulmadıysa bile yeni istem sayılır, süre baştan başlar. Arka plan işi agy'yi uyandırınca da 0 gelir; son `Stop` arka planda iş kaldığını söylediyse tur sürüyor sayılır.
- Alt ajan olayları (`conversationId` ile `rootConversationId` farklı) yok sayılır; agy için yavru gösterilmez.
- `Stop` sırası: hata ya da `ERROR` ise hata; `USER_CANCELED` ise kesildi; `fullyIdle: false` ise arka planda sürüyor; yoksa bitti.
- `CLAUDECODE` ortam değişkeni doluysa hiçbir şey yollanmaz: agy'yi Claude başlatmıştır, uyarıyı Claude'un olayı verir.
- Oturumun süreci, ileticinin üstündeki kabuk olmayan (`cmd`, `powershell`, `pwsh`, `conhost`) ilk süreçtir. Süreç bulunamazsa olay yok sayılır. Sunucu, bildirilen sürecin bağlanan ileticiyi gerçekten başlattığına bakar; başlatmadıysa olayı atar. agy oturumları `agy:` önekiyle tutulur, Claude oturumlarına karışamaz.
- Bitiş olayı gelmeyen çalışma 30 dakika sessizlikten sonra unutulur: ekrandan ve karttan kalkar. Uzun bir araç hâlâ çalışıyor olabilir, bu yüzden güncellemeyi bir süre daha bekletir (bkz. **Otomatik güncelleme**). Cevapsız soru süreye bakılarak kapanmaz: agy kapanınca, yeni tur başlayınca ya da durum satırı 5 dakika boyunca `agent_state: idle` dedikten sonra biter. Soru açıkken agy'nin `idle` deyip demediği denenmedi, süre bu yüzden uzun.
- CLI'da onay: ayrı bir anahtardır, varsayılan kapalı. `~/.gemini/antigravity-cli/settings.json` içindeki `statusLine` yalnızca boşsa kurulur; kullanıcının durum satırı varsa dokunulmaz ve bu söylenir. Yalnızca `tool_confirmation_pending` değişimi kullanılır, soru beklerken yok sayılır. İletici durum tutmaz, her seferinde son hâli yollar; değişimi uygulama bulur. Bitişten sonraki 2 saniyede gelen onay işareti gecikmiş sayılır, uyarı vermez. Cevaptan sonraki 2 saniyede gelen işaret bekletilir; bu sürede geri alınmazsa yeni onaydır ve uyarı verir. Böylece tek bir kayıp ya da sırası karışmış bildirim sonraki onayı susturmaz.
- Masaüstünde onay algılanamaz: belgelenmiş bir işaret yok. Süreye bakıp tahmin edilmez, ayarlarda söylenir.
- Antigravity, `~/.gemini/config` ya da `~/.gemini/antigravity-cli` klasörü varsa bulunmuş sayılır; yalnız `~/.gemini` yetmez (Gemini CLI de oluşturur).
- Antigravity bulunamazsa ayarlardaki bağlantı satırı, CLI'sı bulunamazsa onay satırı gizlenir (0.8.0). Sonradan kurulursa ayarlar yeniden açılınca görünür. Durum okunamazsa satır kalır ve hatayı yazar.
- Kurulum yalnızca ayarlardaki **Antigravity bağlantısı** satırından yapılır; kurulum programı sormaz. Dosya değişmeden önce yedeklenir, yabancı hook'lar korunur, geçersiz JSON'a dokunulmaz. Kaldırma programı Claude ve agy bağlantılarını birbirinden bağımsız kaldırır.
- **Kaldır** CLI onaylarını da kaldırır; onay anahtarı bağlantı kurulmadan açılamaz.
- Hook komutu tırnaksız yazılır, çünkü `cmd /c` üzerinden çalışır. Yolda boşluk ya da özel karakter varsa Windows'un kısa adı (8.3) kullanılır, o da yoksa kurulum açıklamayla reddedilir. Açıklama, kullanıcının kendi klasörü içinde boşluksuz bir yer önerir (0.8.1): başka yerdeki bir klasöre başkaları da yazabilir.
- Ekranda tek maskot vardır. Gösterilen uyarı ya da iş agy'ninse Havai görünür; ikisi de sakin çalışıyorsa Claude'un maskotu kalır.

## Maskot
- Ajan başına alt klasör: `maskot/claude/`, `maskot/agy/`. agy için özgün denizanası Havai kullanılır.
- Görseller koddan ayrı `maskot/` klasöründe durur: `sleep`, `work`, `wait`, `done`, `angry`, `sulk`. SVG, PNG (512 × 512 px, şeffaf) ya da animasyonlu WebP olabilir.
- Eksik durumda `work` görseli kullanılır. Ayarlardan maskot seçilmediyse Claude için varsayılan, `maskot/claude/` içindeki Samet'in dosyalarıdır. Bu klasör 0.4.0'dan beri depoda ve pakettedir; silinmişse yerleşik özgün maskot Pıtır görünür.
- Maskot klasöründeki dosyalar da eklenirkenki gibi denetlenir (0.8.1): en çok 5 MB, içerik uzantıya uygun, PNG ve WebP en çok 4096 × 4096 piksel. SVG'de düz `DOCTYPE` olabilir (Illustrator ve Inkscape yazar), ama köşeli parantez içinde kendi tanımları ve `ENTITY` olamaz. `<use>` en çok 100.000 öğe çoğaltabilir ve 8 kat iç içe olabilir; hangi ad alanından olursa olsun her `href` sayılır, neyi kopyaladığı anlaşılamayan `<use>` reddedilir. Bağlantı (reparse point) olan dosya okunmaz. Uymayan dosya hiç yokmuş gibi sayılır. `work` görseli uymayan eklenmiş maskot listede nedeniyle durur, seçilemez, seçiliyse yerine varsayılan maskot görünür; dosyaları ancak kullanıcı kaldırınca silinir.
- Zıplama, sallanma, `z`, `!`, `?`, `×` ve tik işaretlerini uygulama ekler; görselin içinde olmaz.
- Yapılan işin görselleri (0.7.0): `read`, `edit`, `run`, `web`. Claude, Pıtır ve Havai'de vardır. Olmayan maskotta `work` görseli kalır; ayarlarda bunlar için yükleme yeri yoktur.
- Hata yüzü (`failed`) yalnızca yerleşik maskotlarda vardır; eklenen maskotlarda `wait` görseli kullanılır.
- `maskot/claude/` içindeki SVG'ler, Samet'in verdiği dosyanın düzenlenmiş hâlleri: Claude Code karakteri, hakları Anthropic'te. Samet herkese açık pakete eklenmesini istedi (2026-12-26); kaldırılması istenebileceği kendisine söylendi. Listede **Claude** adıyla görünür, MIT lisansının dışındadır.
- Çalışma görselinde (`work`) yerleşik maskotların da önünde kendi renklerinde bir dizüstü bilgisayar vardır (0.4.0, Samet'in isteği). Kullanıcının eklediği görsellere dokunulmaz.

## Önce denenecek riskler
1. Tarayıcıdaki tam ekran videonun üstünde görünmek.
2. Chrome'daki videoyu duraklatıp devam ettirmek.
3. Tıklayınca doğru pencereyi öne getirmek.
4. Hook'ların iki masaüstü uygulamasında da gerçekten çalışması.
5. Antigravity masaüstünde onay beklendiğini anlamak.

Exclusive fullscreen oyunlarda maskot görünmeyebilir; orada ses devreye girer.

## Sinirlenme
Samet istedi (2026-12-25): uzun süre bakılmayınca maskot farklı animasyonlar yapsın ve sinirlensin. Sırayı Samet belirledi: kızarma sabırsızlanmadan sonra, küsme video durduktan sonra. 15, 20 ve 40 saniye bu sıraya göre önerildi.

| Süre | Tavır |
|---|---|
| 10 sn | Yürüyerek ortaya gelir, kısa ses |
| 15 sn | Sabırsızlanır, ayağını yere vurur |
| 20 sn | Kızarır, zıplar, sağa sola yürür |
| 30 sn | Kaşlarını çatar, videoyu durdurur, kısa ses |
| 40 sn | Küser, sırtını dönüp oturur, arada omzunun üstünden bakar |

- "Gördü" sayılınca sakinleşir ve yerine döner.
- "İş bitti" uyarısında 30 sn'de video durmaz, kaşlarını çatar ve kısa ses çıkar.
- 1. aşama planındaki 20 ve 60 saniyenin yerine bu süreler geçerlidir.

## Ayarlar penceresi
Samet istedi (2026-12-25). Tepsi menüsündeki **Ayarlar** ile açılır, değişiklik hemen uygulanır ve saklanır.

- Maskot: yerleşik olanlar, pakettekiler (**Claude**) ya da veri klasöründeki kendi görsellerin (**Benim**) ve kullanıcının eklediği SVG, PNG ya da WebP görseller. Tek görsel yeter. Var olan ama okunamayan görsel birkaç saniyede bir yeniden denenir; o sırada aynı maskotun önceki görseli, yoksa yerleşik maskot görünür (0.8.0).
- Ses: açık/kapalı ve düzey.
- Videoyu durdur: kapalıysa videoya hiç dokunulmaz.
- Sabır: Sakin süreleri ikiye katlar, Aceleci yarıya indirir.
- Konum sıfırlama, Claude hook'larının durumu, kurulması ve kaldırılması.
- Açılışta okunamayan ayar dosyasının üstüne yazılmaz; o açılıştaki değişiklikler saklanmaz. Bozuk dosyanın üstüne yazılmadan önce `ayarlar.json.bozuk` adıyla kopyası alınır.
- Kayıtta ve ekran paylaşımında gizle (0.8.0): açıkken maskot ve ayarlar penceresi ekran kaydında, paylaşımda ve ekran görüntüsünde çıkmaz, ekranda görünmeyi sürdürür. Varsayılan kapalı; hemen geçerli olur, yeniden açılışta sürer. Windows ikisinden birini bile reddederse ikisi de gizlenmez, ayar kapalıya döner ve nedeni altında yazar. Dosya seçme penceresi, tepsi menüsü ve bildirimler Windows'undur, gizlenmez.
- Dene: bütün tavırları yaklaşık 12 saniyede, videoya dokunmadan gösterir. Gerçek uyarı denemeyi keser.
- Replikler (0.6.0): her durum için bir metin alanı, her satır bir replik. En çok 20 satır, satır başına 80 karakter; fazlası kesilirse yazılır.

## Sürükleme
Samet istedi (2026-12-25). Maskot sol tuşla tutulup istenen yere bırakılır; yeni yeri orası olur ve hatırlanır.

- Havada kalmaz (Samet'in isteği, 2026-12-26; eskiden yukarıda bırakılan yerde dururdu). Bırakılınca paraşüt açılır, hafif sallanarak tam altındaki görev çubuğuna iner; yeni yeri orasıdır. Çok alçaktan bırakılırsa paraşütsüz düşer.
- İnerken yeniden tutulabilir. Ortaya gelme ya da gizlenme inişi keser. Eskiden havada kaydedilmiş yer de görev çubuğuna iner.
- Windows'ta animasyonlar kapalıysa paraşüt yerine yumuşak geçişle iner.
- Basılıyken fare 12 pikselden fazla kayarsa sürükleme sayılır; dövme serisi sürerken bu sınır 32 pikseldir, el kayınca seri sıfırlanmaz (Samet istedi, 2026-12-26). Ayarlarda yoktur.
- Sürüklemek tıklama sayılmaz, uyarıyı kapatmaz. Esc sürüklemeyi iptal eder.
- Sağ tuşla sürüklenmez. Sol tuşla tutarken sağ tuşa basmak hiçbir şey yapmaz (0.8.0).
- Uyarı ortadayken bırakılırsa o da iner ve uyarı görev çubuğunun üstünde sürer; yalnızca balon varken bırakılırsa süresi gelince yine ortaya yürür.

## Fırlatma ve yan ekran
Samet istedi (2026-12-26, 0.5.0). Amaç maskotla oynamak ve onu istenen ekrana atabilmek.

- Hızlı bırakılınca elin hızıyla yay çizerek uçar. Yükselişi bitip düşmeye başlayınca paraşütü açılır, yatay hızı söner ve görev çubuğuna iner. Alçaktaysa paraşütsüz düşer. Yavaş bırakılınca bugünkü gibi tam altına iner.
- Yanda ekran varsa kenarı geçip aynı hızla sürer, yoksa kenardan seker. Üst kenardan çıkmaz. Elle sürüklenerek de öbür ekrana taşınır.
- Pencere yarım saniyede öbür ekrana geçmezse maskot bu ekranda kalır: uçuyorsa kenardan seker. Sonraki 3 saniyede geç kalan geçiş olursa maskot pencerenin olduğu ekranda sürer, evi de orası olur. Bu arada yeniden tutulduysa ya da bırakıldıysa evi değişmez.
- Elle taşırken fare öbür ekrana 24 piksel girince geçer; sınırda titreyen el maskotu gidip getirmez.
- Elle öbür ekrana taşınırken Esc'e basılırsa ilk ekranına döner, evi değişmez.
- İndiği ekran yeni evidir ve hatırlanır (Samet'in kararı). Uyarı yine videonun ekranında çıkar; video yoksa evinin ekranında. Bitince evine döner.
- Evinin ekranı çıkarılırsa ana ekranda durur, takılınca geri gider. Konum sıfırlama ana ekrana döndürür.
- Uçarken yeniden tutulabilir. Ortaya gelme ya da gizlenme uçuşu keser. Windows'ta animasyonlar kapalıysa fırlatma yoktur.
- Fırlatma rekoru (0.8.0): uçarken yatayda aldığı yol, sayfanın pikseliyle ölçülür; ölçek değiştirmez. Kenardan sekince yol toplanır, ekran değiştirirken pencerenin sıçraması sayılmaz. Rekor kırılınca inişte söyler ve küçük bir konfeti çıkar. İlk geçerli fırlatma sessizce kaydedilir; 500 pikselin altı hiç sayılmaz.
- Yalnızca inişle biten uçuş sayılır. Havada basılan ya da tutulan, uyarının, gizlenmenin ya da zamanında olmayan ekran geçişinin kestiği uçuş sayılmaz. Susturulmuşken ya da uyarı varken rekor kaydedilir ama söylenmez, konfeti çıkmaz.
- Yaklaşım: tek pencere ekranlar arasında taşınır; geçişte maskot çok kısa kaybolabilir ve iki ekranda birden yarım görünmez. İki ekranı kaplayan tek pencere farklı ölçeklerde bozulur, ekran başına pencere bu iş için fazla karmaşıktır.

## Replikler
Samet istedi (2026-12-26, 0.5.0). Metinler ve sayılar Claude'un önerisi, elle denemede kesinleşecek.

- Uyurken 1-3 dakikada bir uyanır, 4 saniye konuşur ve yeniden uyur. Vurunca (3. tıklama), elde sallanınca, fırlatılınca ve yere inince de konuşabilir.
- Yalnızca küçük balondur: ses, ortaya gelme ve video durdurma yoktur. Tıklamayı alttaki pencereye geçirir. Uyarı, tanışma balonu ve oturum kartı her zaman önce gelir.
- Susturulmuşken, ekran kilitliyken ve maskot gizliyken uykudan uyanıp konuşmaz.
- Uyanma, uyarı, susturma, tanışma balonu, oturum kartı, gizlenme ya da elle tutmayla hemen biter; süre baştan sayılır. Susturulmuşken hiçbir replik çıkmaz, dövme cümleleri de.
- Fırlatınca hep, inince iki seferde bir konuşur; yavaş bırakınca konuşmaz. Fırlatma repliği uçuş boyunca, en az 2,5 saniye durur; iniş repliği onu bekler.
- Rekor kırılan inişte her zaman `3.240 piksel, yeni rekor!` der; olağan iniş repliğinin yerine geçer (0.8.0).
- Sallama tutuş başına bir kez konuşturur: 1 saniyede 4 yön değişimi, her biri en az 60 piksel. Sallama ve uzun tutma cümleleri birbirini kesmez; sallanınca konuştuysa o tutuşta uzun tutma cümlesi çıkmaz.
- Aynı replik art arda gelmez.
- 0.6.0: Ayarlar'da uyanma, vurma, sallama, fırlatma ve iniş için kendi replikler yazılabilir; hazır olanlara eklenir, yerlerine geçmez.
- 0.6.0: Yerel saate göre gece (00:00-04:59) ve sabah (06:00-09:59) uyanmalarında genel repliklere o saate özgü olanlar da karışır.
- 0.6.0: En az 5 dakika uzak kalıp dönünce ve hiç haber yoksa 4 saniyelik bir "hoş geldin" der. Uzak kalmanın tanımı "Sen yokken" bölümündedir; kısa kilitte söylemez. Uyanma repliğiyle aynı durumlarda susar, sonradan telafi etmez. Uyarı ya da özetle birlikte çıkmaz. Kendi replik yazılamaz.

## Daha az rahatsızlık
Sonraki sürüm, 2. faz. Ayrıntılar Claude'un önerisi, elle denemede kesinleşecek.

- Susturma: tepsi menüsünde **5 dakika sustur** ve **30 dakika sustur**. Bu sürede balon, ortaya gelme, ses ve video durdurma yoktur; süre bitince kendiliğinden açılır, istenirse menüden erken bitirilir. Bitince hâlâ görülmemiş uyarılar balondan başlar. Uygulama yeniden açılırsa susturma sürmez.
- Gizleme (0.8.0): tepside **Ben açana kadar gizle**. Süresizdir: maskotu ve yavruları gizler, susturur. Balon, ses, video durdurma, ipucu ve replik yoktur.
  - **Susturmayı bitir** ikisini de bitirir; görülmemiş uyarılar balondan başlar, ertelenmiş olanlar kendi süresini bekler.
  - Gizliyken süreli susturma seçilirse maskot görünür ve o süre başlar. Süreli susturma varken gizle seçilirse süre silinir.
  - Tepsi simgesinin ipucu `(gizli, susturuldu)` olur; süreli susturmada `(susturuldu)` kalır.
  - Maskotun durdurduğu video devam eder. `Ctrl+Alt+Y` maskotu göstermez, susturmadaki gibi yalnızca önceki pencereye döndürür. Ayarlar tepsiden yine açılır.
  - **Dene** gizliyken de çalışır: maskot yalnızca deneme boyunca görünür, sonra yine gizlenir. Deneme sürerken gizle seçilirse deneme biter.
  - Uygulama yeniden açılınca sürmez. Uygulamanın kendiliğinden kapanmasını engellemez, bkz. "Teknik kararlar".
- Oturuma özel susturma (0.6.0): oturum kartındaki zille, bkz. "Oturum kartı". Tepsideki susturma ondan bağımsızdır.
- Erteleme (0.8.0): **3 dk sonra hatırlat** bir oturumun uyarısını 3 dakika gizler, sonra balondan başlatır. Sabır ayarı bu süreyi değiştirmez. İstendiği kadar ertelenebilir.
  - Maskot yerine döner, o oturum için durdurduğu video devam eder. Öbür oturumların uyarısı normal sürer; ertelenen uyarı `+1` sayısına girmez.
  - Cevap, yeni istem, yeni uyarı ya da oturumun bitmesi ertelemeyi siler. Oturumun penceresine gitmek yine "gördü" sayılır. Zili değiştirmek ertelemeyi silmez.
  - Yalnızca açık ve görülmemiş uyarı ertelenir. Uyarı o sırada cevaplandıysa ya da yerine yenisi geldiyse hiçbir şey olmaz. Deneme uyarısı ertelenmez, biter.
  - Ertelenen uyarı "yok" sayılmaz: güncelleme kurulmaz, son oturum bitse de uygulama kapanmaz, süreci kapanan oturumun "bitti" haberi süresi gelince söylenir.
  - Ekran kilitliyken süre durur. Susturma varken dolarsa uyarı susturma bitince görünür.
  - Önceden balonda bekletilen uyarı erteleme bitince yeniden bekletilmez, aynı bitiş için konfeti yeniden çıkmaz.
  - Yalnızca bellektedir, diske yazılmaz.
  - Balondaki **3 dk sonra** düğmesinden ya da sağ tık menüsünden seçilir.
- 30 saniyeden kısa süren işte "bitti" yalnızca balondur, ortaya gelmez. Süre bilinmiyorsa uzun sayılır. Sabır ayarı bu 30 saniyeyi değiştirmez.
- Hareket alanı: ayarlarda çalışma alanının genişliğine göre başlangıç ve bitiş yüzdesi. Varsayılan %0-%100 değildir: ayar yapılmadıysa eski kısa gezinti sürer. Elle bırakılan yer serbesttir, kendi yürüyüşü aralıkta kalır. Uyarıda ortaya gelme aralıktan etkilenmez.

## Sağ tık menüsü ve balon
0.8.0. Samet istedi (2026-12-26). Ayrıntılar Claude'un önerisi, elle denemede kesinleşecek.

- Maskota sağ tıklayınca üstünde menü açılır. Satırlar sırayla: **3 dk sonra hatırlat** (yalnızca uyarı varken), **Ayarlar**, **5 dakika sustur**, **30 dakika sustur**, **Ben açana kadar gizle**, **Susturmayı bitir** (yalnızca susturulmuşken), **Çık**. Tepsideki aynı adlı satırlarla aynı işi yapar.
- Kart gibi maskotun penceresinde çizilir, odak almaz. Tarayıcının kendi menüsü hiçbir yerde açılmaz; tek istisna ayarlardaki yazı alanlarıdır, yapıştırmak için.
- Sağ tık dövme, sevme ya da sürükleme sayılmaz, uyarıyı kapatmaz, pencere getirmez. Susturulmuşken de menü açılır.
- Elde tutarken ve havadayken açılmaz. Kaçan ya da canı yanan maskot menü açılınca yatışır.
- Menü açılınca kart kapanır; menü açıkken kart açılmaz, balon görünmez, maskot olduğu yerde durur, konuşmaz. Söylenecek ipucu menü kapanınca söylenir.
- Şunlarda kapanır: satır seçilince, yeniden sağ tıklanınca, maskota basılınca, fare menüden ve maskottan 0,3 saniye ayrılınca, maskot gizlenince, ekran ya da çalışma alanı değişince. Ekranın dışına taşmaz.
- Uyarı sürerken süre işler. Menü açılırken var olan uyarı ilerlerse menü açık kalır, maskot menü kapanınca ortaya yürür. Başka bir uyarı maskotu ortaya çağırırsa menü de kart gibi kapanır.
- Erteleme satırı menü açıkken ilk görülen uyarı içindir. O uyarı biterse ya da yerine başkası geçerse satır kalkar; yenisini ertelemek için menü yeniden açılır. Öbür satırlar yer değiştirmez: susturma o arada biterse **Susturmayı bitir** yerinde soluk kalır.
- Satıra ya da düğmeye basılıyken menü ve balon değişmez, yerinden oynamaz. Basılan düğme yalnızca basıldığı uyarıyı erteler; o uyarı bittiyse hiçbir şey yapmaz.

Balon tıklaması:
- Uyarının balonunda küçük bir **3 dk sonra** düğmesi vardır. Balonun kalanına tıklamak maskota tıklamakla aynıdır.
- Özet balonu oturum kartını açar. Birkaç oturumu anlattığı için düğmesi yoktur; 15 saniye sonra uyarının kendi balonu düğmesiyle döner.
- Tanışma balonu Ayarlar'ı açar. Denemenin balonunda düğme, menüsünde erteleme satırı yoktur.
- Sohbet, dövme cümleleri ve "sekmesine bak" ipucu tıklamayı geçirir.
- Yeni çıkan ya da başka bir uyarıya geçen balon 0,4 saniye tıklama saymaz: çift tıklama sıradaki uyarıyı görülmeden kapatmasın. Özet balonundan açılan kart da ilk 0,4 saniye satır ve zil tıklaması saymaz.
- Balonun bir yerinde basıp düğmesinde bırakmak ya da tersi tıklama sayılmaz.
- Tıklama alanı yalnızca görünen balon ya da menü kadar büyür, kapanınca hemen küçülür.

## Dövme tepkileri
Samet istedi. Tıklama sayıları (3 ve 6) onun kararı, kalan sayılar elle denemede kesinleşecek öneriler.

- Uyarı yokken yapılan art arda tıklamalar sayılır. 1 ve 2: küçük ezilme. 3: canı yanar (sersem yüz, titreme). 6: görev çubuğu boyunca sağa sola koşar. Koşarken tıklanırsa ters yöne döner ve kaçış uzar.
- Serinin ilk tıklaması eskisi gibi oturumun penceresini öne getirir, sonrakiler getirmez.
- Köşede koşarken tıklanırsa ya da 1,5 saniyeden uzun elde tutulursa küçük balonda birkaç cümleden biri çıkar: "Artık canımı yakma, lütfen dur" gibi. Ses çıkmaz.
- 4 saniye dokunulmazsa sakinleşir ve yerine yürür.
- Sağ tık dövme sayılmaz (0.8.0).
- Uyarı varken ilk tıklama uyarıyı kapatıp oturuma götürür, dövme sayılmaz. Yeni uyarı gelirse tepki hemen kesilir.
- Windows'ta animasyonlar kapalıysa koşmaz; yalnızca yüz ve balon değişir.

## Hareketler
- Sürüklerken hızına göre sallanır, bırakınca ezilip toparlanır.
- Uyarı görülünce rahatlar: bir kez zıplar, sonra yerine yürür. Küsmüşse önce yüzünü döner.
- Tam ekranda uyarı gelince önce yalnızca kafasını çıkarır, kısa süre sonra yürüyerek gelir. Kademe süreleri değişmez.
- Videoyu durdururken ekrana vurur.
- Uyanınca gerinir, uykuya geçerken yatar.
- Çalışırken yaptığı işe göre poz alır (0.7.0): okurken kitap, düzenlerken çekiç, komutta terminal, web'de teleskop; diğer araçlarda dizüstü bilgisayar.
  - Yalnızca gösterilen oturumun kendi aracına bakılır; alt ajanların işini yavrular gösterir. Aynı anda birkaç araç çalışıyorsa son başlayan sayılır.
  - Her görsel en az 3 saniye kalır, sonra o anki son iş gösterilir. Uyarı, uyku ve diğer durumlar beklemez.
  - Son araç bittikten 8 saniye sonra dizüstü bilgisayara döner. Aracın başladığı duyulmuyorsa (`PreToolUse` yoksa) son biten araca bakılır.
  - Geç gelen ya da kaybolan araç olayı uyarıyı kapatmaz, biten turu geri getirmez. Bitişi gelmeyen araç tur bitince, en geç 2 saatte unutulur.
  - Araca verilen komut ya da yol bunun için iletilmez, saklanmaz. Poz değişimi ses ya da uyarı çıkarmaz.
- Windows'ta animasyonlar kapalıysa bunların hiçbiri oynamaz; poz görseli yine değişir.

## Alt ajan yavruları
Samet'in fikri. Çalışan her alt ajan için maskotun küçük bir kopyası arkasında durur ve onunla yürür.

- Olaylar: `SubagentStart` ve `SubagentStop`. İkisi yeni hook'tur; eski kurulumda ayarlar penceresi **Yeniden kur** önerir.
- Bütün oturumların alt ajanları toplanır. Alt ajan bitince yavru zıplayıp kaybolur.
- Bitişi hiç gelmeyen yavru kalmaz: oturum bitince, hata verince, kesilince ya da kapanınca o oturumun yavruları gider; en geç 2 saatte silinir.
- En çok kaç yavru görüneceği ayarlardan seçilir: Kapalı, 2, 4, 8, Sınırsız; varsayılan 4. Fazlası `+3` gibi sayıyla yazılır. Sınırsızda ekrana sığacak kadar küçülüp sıklaşırlar.
- Uyarı gelince yerlerinde bekler, ses çıkarmazlar; ortaya yalnızca büyük maskot yürür.
- Tıklanmazlar, tıklama altlarındaki pencereye geçer. Maskot gizliyken onlar da gizlidir.

## Çevreye uyum
Sonraki sürüm, 5. faz. Kısayol tuşu ve süreler Claude'un önerisi, elle denemede kesinleşecek.

- Uyarı, oynayan videonun olduğu ekranda çıkar. Video yoksa ya da bulunamazsa evinin ekranında (0.5.0; başta birincil ekran). Uyarı bitince yaklaşık 3 saniye sonra evinin ekranına döner. Uyarı sürerken ekran değiştirmez.
- `Ctrl+Alt+Y` ekrandaki uyarıya tıklamakla aynıdır: susturur ve oturumun penceresini öne getirir. Ayarlardan kapatılır.
- Mikrofon kullanılırken uyarı ses çıkarmaz, görüntü aynı kalır.
- Bilgisayar kilitliyken süreler bekler, video durdurulmaz. Kilit açılınca uyarı kaldığı yerden sürer.

## Dalmadıysan rahatsız etme
0.3.0. Samet planı onayladı (2026-12-25); süreler Claude'un önerisi, elle denemede kesinleşecek.

- Uyarı iki durumda balonda bekletilir:
  - Video oynamıyor ve klavye ya da fare son 10 saniyede kullanıldı: en çok 2 dakika.
  - Bekleyen oturumun penceresi ekranda görünüyor ama önde değil: ilk 30 saniye.
- Bekletme bitince kademeler balondan başlar ve normal sırayla ilerler. Bir uyarı en çok bir kez bekletilir; bekletme bittikten sonra yeniden başlamaz. İki durum birlikte olursa toplam bekletme yine en çok 2 dakikadır.
- Video oynuyorsa ve pencere görünmüyorsa kademeler eskisi gibidir. Video oynayıp oynamadığı ya da pencerenin görünürlüğü bilinemezse bekletilmez.
- Pencere, küçültülmemişse ve alanının en az yarısı başka pencerelerin altında değilse görünür sayılır.
- Yalnızca son girişin zamanı okunur. Hangi tuşa basıldığı ya da farenin nereye tıkladığı okunmaz ve saklanmaz.
- Ayar: **Dalmadıysam bekle**, varsayılan açık. Sabır ayarı bu süreleri de ölçekler. Deneme düğmesi bekletilmez.

## Videoya dönüş
0.3.0. Samet planı onayladı (2026-12-25).

- `Ctrl+Alt+Y` ya da maskota tıklama uyarıdan oturumun penceresine götürürken o an öndeki pencere hatırlanır. Uyarı yokken kısayola yeniden basılınca o pencere öne gelir ve unutulur.
- Pencere kapandıysa, yerine başka bir pencere geldiyse ya da 10 dakika geçtiyse hiçbir şey olmaz.
- Maskotun durdurduğu video, oturumun penceresine geçince değil, cevap verilince devam eder: cevap, o oturumun beklemeyi bitiren olayıdır. Olay gelmezse hatırlanan pencereye dönülünce devam eder. Hatırlanan pencere yoksa (terminale tıklamadan gidildiyse) oturumun penceresinden ayrılıp başka bir pencerede 2 saniye kalmak dönüş sayılır.
- Uyarı yalnızca susturulduysa (pencere bulunamadıysa) ya da ertelendiyse video hemen devam eder.
- Oturum biterse, uygulama kapanırsa ya da video durduktan sonra 10 dakika geçerse video bırakılır; yalnızca uygulamanın durdurduğu ve kullanıcının dokunmadığı video oynatılır.

## Bağlantı sağlığı
0.4.0. Samet beyin fırtınasından plan çıkarılıp uygulanmasını istedi (2026-12-25); ayrıntılar Claude'un önerisi.

- Ayarlar penceresi Claude ve Antigravity için son olayın ne kadar önce geldiğini gösterir. Olay yoksa "Bu açılışta olay gelmedi" yazar; bu tek başına arıza sayılmaz, çünkü açık oturum olmayabilir.
- Yalnızca kaynak ve zaman bellekte tutulur. Proje adı, araç, komut ve yol gösterilmez, hiçbiri diske yazılmaz.
- Kullanıcının Claude ayarında `disableAllHooks` açıksa bu söylenir. Uygulama bu ayarı değiştirmez. Proje ve yönetici ayarları görülemez.
- `CLAUDE_CONFIG_DIR` ayarlıysa hook'lar oradaki `settings.json` dosyasına kurulur. Kaldırma hem orayı hem `~/.claude` klasörünü temizler.
- Eski `http` hook'ları güvenli değildir: uygulama kapalıyken bilgisayardaki başka bir kullanıcı portu açıp Claude Code'a cevap verebilir. Kullanılan dosyada ya da `~/.claude/settings.json` içinde varsa ayarlar bunu söyler ve **Yeniden kur** düğmesini gösterir (0.8.1). Dosyalar bakarken yalnızca okunur. **Yeniden kur** kullanılan dosyayı, `~/.claude` içindekini de yalnızca orada eski `http` hook'u varsa düzeltir. Biri olmazsa hata hangi dosyanın değiştiğini, hangisinin değişmediğini ve eski hook'ların nerede kaldığını yoluyla söyler; kurulum programı bunu `--hook-kur` çıkış kodundan (1, 2, 3) bilir.
- Hook kurma ve kaldırma tepsi menüsünde yer almaz, yalnızca Ayarlar'dadır. Kurulum programının komut satırı seçenekleri kalır.

## İlk tanışma
0.4.0.

- Açılışta Claude hook'ları eksikse, ya da hiç yoksa ve Antigravity de bağlı değilse, maskot bunu balonla söyler; maskota ya da balona tıklanınca Ayarlar açılır. Her sürümde bir kez çıkar. Ses, ortaya gelme ve video durdurma yoktur; gerçek uyarı balonun yerini alır.
- Hiçbir şey kendiliğinden kurulmaz.
- Ayarlar'da sürüm numarası ve sürümler sayfasını tarayıcıda açan düğme vardır. Yeni sürüm denetimi "Otomatik güncelleme" bölümündedir.
- Ses düzeyinin yanındaki **Dinle** düğmesi dört sesi sırayla bir kez çalar.
- Onay, soru, hata ve bitişin ayrı kısa sesleri vardır (0.6.0). Çalma anları, ses düzeyi, mikrofon ve susturma kuralları aynıdır.
- İstemden bitişe 10 dakikadan uzun süren iş başarıyla bitip uyarısı görününce maskotun çevresinde bir kez kısa konfeti çıkar. Hatada ve zili "yalnızca balon"da olan oturumda çıkmaz, tıklamayı engellemez. Maskot yerine varınca patlar; ekran kilitliyse kilit açılınca. Susturma bitince ya da zil değişince aynı bitiş için yeniden çıkmaz. Windows'ta animasyonlar kapalıysa çıkmaz. Fırlatma rekorunun küçük konfetisi bundan ayrıdır, bu kutlamanın hakkını harcamaz (0.8.0).

## Sevme
0.4.0. Sayılar elle denemede kesinleşecek.

- Uyarı yokken fare, tuşa basılmadan maskotun üstünde kısa sürede birkaç kez yön değiştirirse maskot gözlerini kapatır ve kalp çıkar. Üstünden bir kez geçmek sayılmaz. Ses çıkmaz.
- Dövme tepkisi sürüyorsa sevmek onu yatıştırır. Tıklama, sürükleme, sağ tık menüsü ve gelen uyarı sevmeyi hemen keser. Menü açıkken sevilmez.
- Yavrular büyük maskot dövülünce birbirine sokulur, sevilince birlikte bir kez zıplar.
- Windows'ta animasyonlar kapalıysa yalnızca yüz ve kalp görünür, hareket oynamaz.

## Oturum kartı
0.4.0. Samet istedi (2026-12-26). İlk tasarımdaki "panel yok" kararını değiştirir.

- Fare maskotun üstünde yaklaşık yarım saniye kıpırdamadan durunca açılır. Gezdirmek sevme sayılır, kartı açmaz.
- Her satırda proje, durum ve süre yazar: `sbypass çalışıyor 4 dk`, `portfolyo onay bekliyor 1 dk`, `adisyon bitti`. Komut, araç içeriği ve yol gösterilmez.
- Oturumun adı (0.8.0): kart, balon, "sen yokken" özeti ve "sekmesine bak" ipucu aynı adı kullanır. agy oturumlarında ad yoktur, gerisi aynıdır.
  - `/rename` ile ad verilmişse `portfolyo · Ödeme sayfası` yazar. Ad en çok 40 karakterdir, kontrol karakterleri boşluk olur. Görünmeyen ve yazı yönünü değiştiren karakterler silinir; geriye bir şey kalmazsa ad yok sayılır. Birleşik emojiler bu yüzden ayrılabilir. Yeni ad sonraki istemde görünür.
  - Aynı adlı projeler farklı klasörlerdeyse `iş/portfolyo` yazar. Büyük küçük harf ve `/` ile `\` farkı önemsizdir. Üst klasör yoksa (sürücü kökü) ya da adı kullanıcı klasörünün adıysa yazılmaz, numara kullanılır. Üst klasörlerin adı da aynıysa ikisi aynı klasör sayılır.
  - Aynı klasörde birden çok oturum varsa `portfolyo 1`, `portfolyo 2` yazar. Tek oturum yalnızca `portfolyo` olur. Numara oturum başlayınca verilir, bitene kadar değişmez: 1 kapanınca 2 yine `portfolyo 2` kalır, yeni oturum boştaki en küçük numarayı alır. 30 dakika sessizlikten sonra unutulan agy oturumunun numarası süreci yaşadıkça başkasına verilmez, dönünce yine onundur. Oturum başka klasöre geçerse orada ayrı numara alır, dönünce eskisini kullanır.
  - Aynı projede aynı ad iki oturuma verilmişse onlar da üst klasör ya da numarayla ayrılır.
  - Kullanıcı klasörünün kendisinde açılan oturum `Kullanıcı klasörü` diye görünür; klasörün adı hiç yazılmaz.
  - Uzun ad kartta ve özette kısalır, numara kısalmaz.
  - Oturum adı ve numara yalnızca bellektedir, günlüğe yazılmaz.
- Sıra: cevap bekleyenler, görülmemiş biten ya da hata verenler, çalışanlar, kalanlar. Oturum yoksa "Açık oturum yok" yazar.
- Satıra tıklayınca o oturumun penceresi öne gelir ve uyarısı görülmüş sayılır. Penceresi bulunamayan satır tıklanamaz.
- Yalnızca sakinken ve balon varken açılır; sürüklerken, dövülürken, sevilirken, inerken ve maskot ortadayken açılmaz. Fare karttan ve maskottan ayrılınca ya da sağ tık menüsü açılınca kapanır. Kart açıkken maskot gezinmez.
- Kart açıkken hiçbir satır ekranda yer değiştirmez, zil farenin altından kaçmaz (0.6.0):
  - Genişliği sabittir. Yeni oturum en üste eklenir, kart yukarı doğru büyür. Yukarıda yer kalmayınca ya da 8 satırı geçince liste kayar; yeni satır görünmek için yukarı kaydırılır.
  - Biten oturumun satırı kart kapanana kadar yerinde soluk durur, "kapandı" yazar, zili yoktur ve tıklanamaz.
  - Kart yeniden açılınca sıra tazelenir, kapanan oturumlar kalkar.
- Süren iş (0.7.0): bir araç 10 saniyedir çalışıyorsa satırda "çalışıyor" yerine adı ve kendi süresi yazar: `sbypass · Bash · 12 dk`. Daha kısa araçlar yazılmaz, yoksa satır titrer. Birkaçı birden sürüyorsa son başlayanı yazar. Satırın yeri değişmez, uyarı ya da ses çıkmaz. Onay beklerken araç yazmaz.
- Kart yalnızca açıkken bilgi ister; hiçbir şey diske yazılmaz.
- Doğru sekme (0.7.0): satıra, uyarıya ya da maskota tıklayınca ve `Ctrl+Alt+Y`'de oturumun yalnızca penceresi değil, sekmesi de açılır. Kendiliğinden asla olmaz. Terminal, oturumu başlatan süreçlerden ve pencerenin sahibinden anlaşılır; emin olunamazsa hiçbir sekmeye dokunulmaz.
  - Windows Terminal: sekmelerin hangi sürece ait olduğu dışarıdan görünmez. Aynı programın kısa ömürlü yardımcısı (`--sekme`) oturumun konsoluna bir anlığına eşsiz bir başlık verir, o başlığı gösteren tek sekmeyi seçer. Eski başlık her durumda, seçimden önce geri konur; oturum bu arada yeni başlık koyduysa ona dokunulmaz, sekme görünmediyse bir kez daha denenir. Yarıda kalmış bir yardımcıdan kalan başlık temizlenir. Aynı anda tek yardımcı çalışır; daha yeni bir tıklama eskisinin yerine geçer. Görünen tek pencere o değilse öne getirmek için sonucu bekler (en çok 1,7 saniye), yoksa pencere hemen gelir. Sekme başka bir pencereden çıkarsa oturumun penceresi olarak o hatırlanır.
  - Warp: iletici, Warp'ın oturuma verdiği `WARP_FOCUS_URL` adresini yerel sunucuya iletir. Yalnızca `warp://session/` ve 32 onaltılık haneden oluşan adres kabul edilir, yalnızca bellekte durur, günlüğe yazılmaz. Belgelenmemiş bir özelliktir; Warp kaldırırsa pencere yine öne gelir. agy oturumlarında bu adres iletilmez.
  - Sekme seçilemezse (WezTerm gibi terminaller, bölünmüş ya da adı elle değiştirilmiş sekme, yönetici olarak açılmış terminal) pencere yine öne gelir, sakin maskot 5 saniye balonda `sbypass sekmesine bak` der, her oturum sürecinde yalnızca bir kez. Uyarı varken, susturulmuşken ya da maskot gizliyken demez; bu 5 saniye içinde biterse o zaman der, bitmezse söylenmiş sayılmaz. Dürtülünce yarıda kalırsa sonra baştan söyler. Penceresi yeterli olanlarda da demez: klasik konsol, Claude masaüstü, VS Code ve Cursor.
- Zil (0.6.0): her satırın sonunda durur, tıkladıkça sırayla değişir: hepsi → yalnızca balon → sessiz → hepsi. Pencereyi açmaz, kartı kapatmaz.
  - Yalnızca balon: o oturumun uyarısı balonda kalır. Maskot ortaya yürümez, ses çıkmaz, video durmaz, sinirlenmez.
  - Sessiz: uyarı çıkmaz, `+1` sayısına girmez, durumu yine izlenir. Cevap bekliyorsa kartta yine cevap bekleyenlerle en üsttedir; satırı kırmızı zeminlidir, zilinin üstü çizilidir.
  - Yalnızca o oturumu etkiler. Zili açık oturumların uyarısı, daha yeni ya da kısa bir iş olsa da, yalnızca balondakinden önce gösterilir.
  - Uyarı sürerken değişirse hemen geçerli olur; maskotun o oturum için durdurduğu video devam eder. Yeniden "hepsi" olunca görülmemiş uyarı balondan başlar, görülmüş olan geri gelmez, ertelenen süresini bekler.
  - Seçim yalnızca bellektedir, oturum bitince ya da süreci kapanınca silinir. 30 dakika sessizlikten sonra unutulan agy oturumu yeniden olay gönderirse seçimi geri gelir. Süreci kapanan sessiz oturumun bitişi ayrıca haber verilmez.

## Sen yokken
0.6.0. Samet istedi (2026-12-26). Sayılar ve birlikte çalışma kuralları Claude'un önerisi, elle denemede kesinleşecek.

- Uzak kalmak: 5 dakika klavye ve fare hareketi olmaması ya da ne kadar kısa olursa olsun ekranın kilitlenmesi. Dönüş, bundan sonraki ilk harekettir; kilitliyse ayrıca kilidin açılması gerekir. Yönetici izni penceresi kilit sayılmaz.
- Dönünce en az iki oturumun görülmemiş haberi (cevap bekliyor, bitti, hata verdi) varsa tek balonda özetlenir: `sbypass 4 dakikadır bekliyor, portfolyo bitti`. Bekleyenler önce gelir. En çok üç oturum adıyla yazılır, kalanı `ve 2 oturum daha` olur; uzun ad kısaltılır.
- Tek haberde özet yoktur, normal uyarı zaten söyler.
- Özet ayrı bir uyarı değildir: ekrandaki uyarının balonundaki yazının yerine geçer. Aşamalar, ses, video durdurma ve devam ettirme, kilit ve tam ekran davranışı hiç değişmez. Kendi sesi yoktur.
- 15 saniye görünür, sonra uyarının kendi yazısı döner. Haberi geçen oturum özetten düşer; ikiden az haber kalınca ya da yeni bir uyarı gelince özet hemen biter.
- Aynı haberler bir kez özetlenir. En az 2 saniye göründüyse, tıklandıysa ya da kart açıldıysa söylenmiş sayılır. Araya yeni bir haber girerse sonraki dönüşte hepsi yeniden özetlenir.
- Maskota ya da özet balonuna tıklayınca oturum kartı açılır; maskot ortadaysa kart kapanana kadar orada durur. Zil değişince ya da kart açılırken zaten var olan bir uyarı öne geçince veya ilerleyince kart açık kalır; sonradan gelen yeni bir uyarı maskotu ortaya çağırırsa kapanır. Fare o sırada maskottan ayrılmışsa kart kendiliğinden kapanır, maskot yoluna devam eder. Pencere öne gelmez, hiçbir oturum görülmüş sayılmaz. `Ctrl+Alt+Y` özete değil, alttaki uyarıya uyar.
- Sessiz oturumlar özete girmez, yalnızca balonda olanlar girer. Ertelenen uyarı da girer; ama özet başka bir uyarının balonunda görünür, ekranda uyarı yoksa çıkmaz.
- Susturulmuşken özet çıkmaz; çıkmışken susturulur ya da kilitlenirse biter. Susturma sırasındaki dönüş sonradan özetlenmez. Mikrofon kullanılırken yalnızca yazı olduğu için çıkar.
- Deneme ve tanışma balonu uyarı varken olmadığından özetle çakışmaz. Kart açıksa özet yerine kart kalır. Maskot elde ya da havadayken yalnızca yazı değişir.
- Yalnızca oturumun kartta görünen adı, durum ve süre kullanılır; hiçbir şey diske ya da günlüğe yazılmaz.

## Otomatik güncelleme
0.4.0. Samet istedi (2026-12-26).

- Uygulama her açılışta GitHub'daki son sürüme bakar. Yeni sürüm varsa arka planda indirir, sakin bir anda sessizce kurar, sonra yeniden açılır. İnternet yoksa ya da bir hata olursa sessiz geçer.
- Şunlardan biri varken kurmaz, bekler:
  - süren bir tur ya da çalışan alt ajan (0.8.0). İki tur arasındaki boşluk yeterlidir. Cevap bekleyen tur görülmüş olsa da sürüyor sayılır: onaydan sonra araç bitene kadar haber gelmez. Stop'tan sonra arka planda süren alt ajan da sayılır, komut sayılmaz.
    - Oturumdan 2 saat hiç olay gelmezse artık bekletmez: bitişi haber verilmemiş olabilir. Kartta görünmeyi sürdürür. Oturumun ve alt ajanlarının her olayı süreyi yeniden başlatır; agy'nin kendini yineleyen durum satırı yalnızca bir şey değiştirince başlatır.
    - 30 dakika sessizlikten sonra unutulan agy turu da son olayından 2 saat sonrasına kadar bekletir. Süreci kapanırsa ya da turun bittiği haber verilirse beklemez. Uygulamanın kapanmasını engellemez.
    - Ekran kilitliyken süre işler, çünkü iş de sürer. Bilgisayar uykudayken işlemez.
  - ekranda, ertelenmiş ya da gelmek üzere olan bir uyarı
  - susturma ya da **Ben açana kadar gizle** (yeniden açılışta kaybolurdu)
  - zili "hepsi"nde olmayan bir oturum (seçim yeniden açılışta kaybolurdu)
  - deneme
  - ilk tanışma balonu
  - maskotun durdurduğu, henüz devam etmeyen video
  - açık oturum kartı ya da sağ tık menüsü
  - maskot elde ya da bırakılalı 20 saniye olmamış (iniş ve yeni yerin kaydı)
  - açık ya da açılmakta olan ayarlar penceresi
  - son oturum bittiği için kapanmak üzere olan uygulama
- Koşullara kurulum programı başlamadan hemen önce bir kez daha bakılır; bu arada bir şey çıktıysa kurulumdan vazgeçilir ve yeniden beklenir. Bu son bakıştan uygulamanın kapanmasına kadar geçen kısa sürede gelen olay kaybolur.
- Beklerken **Otomatik güncelle** kapatılırsa inen paket atılır; yeniden açılırsa sonraki açılışta bakılır.
- Tauri'nin imzalı güncelleyicisi kullanılır: yalnızca Samet'in gizli anahtarıyla imzalanmış paket kurulur. Gizli anahtar depoya girmez. Kaybolursa kurulu uygulamalar bir daha kendiliğinden güncellenemez.
- Paket yalnızca `https://github.com` üzerindeki `SametDrs/masaustu-maskotu` ya da `SametDrs/masaustu-yaratigi` deposunun `releases/download/` yolundan istenir (büyük küçük harf ayrılmaz), 100 MB'ı aşarsa indirme kesilir (0.8.1). GitHub'ın dosya sunucusuna yönlendirmesi izlenir. Geliştirme derlemesi depoya bakmaz.
- Bir sürüm kurulamazsa aynı sürüm 24 saat boyunca yeniden denenmez; yoksa uygulama durmadan kapanıp açılırdı. Vazgeçilen kurulum deneme sayılmaz.
- GitHub'a sürüm dosyası isteğinden başka bir şey gönderilmez: oturum, proje ve ayar bilgisi gitmez. Sunucu yine yalnızca `127.0.0.1` dinler.
- Ayarlar'da **Otomatik güncelle** anahtarı, varsayılan açık. Kapalıyken uygulama internete hiç bağlanmaz. Ayar dosyası bozuksa ya da okunamıyorsa anahtar kapalı sayılır.
- 0.1.0'da güncelleyici yoktur; onu kullananlar 0.4.0'ı bir kez elle kurar.
- Hook'lar güncellemede değişmez. Yeni sürüm yeni hook isterse maskot bunu balonla söyler.
