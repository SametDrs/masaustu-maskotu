# Masaüstü Maskotu

Claude Code (deneysel olarak Antigravity de) onay ya da cevap beklediğinde veya işi bitirdiğinde, video izlerken dalan kullanıcıyı kademeli olarak uyaran Windows 11 uygulaması. Uygulama yalnızca `127.0.0.1:47831` adresini dinler; oturum, proje ve ayar bilgilerin bilgisayarından çıkmaz. İnternete yalnızca yeni sürüm için, GitHub'a bağlanır; bunu [Ayarlar'dan kapatabilirsin](#güncelleme).

![Pıtır onay beklendiğini haber veriyor: balon çıkıyor, ortaya yürüyor, kızarıyor ve yerine dönüyor](docs/tanitim.gif)

## Ne yapar
- Oturum yokken maskot uyur, Claude çalışırken görev çubuğunun üstünde gezer. Pıtır ve Havai çalışırken laptop tutar.
- Onay, cevap ya da bitiş uyarısında balon çıkar ve aşağıdaki sıra izlenir.

| Süre | Tavır |
|---|---|
| 10 sn | Yürüyerek ortaya gelir, kısa ses |
| 15 sn | Sabırsızlanır, ayağını yere vurur |
| 20 sn | Kızarır, zıplar, sağa sola yürür |
| 30 sn | Kaşlarını çatar, videoyu durdurur, kısa ses |
| 40 sn | Küser, sırtını dönüp oturur, arada omzunun üstünden bakar |

- "İş bitti" uyarısında video durmaz, maskot kaşlarını çatar ve kısa ses çıkarır.
- Oturumun penceresine dönünce ya da maskota veya balonuna tıklayınca uyarı kesilir. Balondaki **3 dk sonra** uyarıyı erteler; bkz. [Susturma ve erteleme](#susturma-ve-erteleme). Maskotun durdurduğu video, cevap verince ya da videoya dönünce devam eder; senin durdurduğuna dokunmaz.
- Balondaki işaret ne olduğunu söyler: `!` onay, `?` soru, kırmızı `×` hata. Bekleyen başka oturum varsa sayısı `(+1)` gibi yazılır.
- 30 saniyeden kısa süren işin "bitti" uyarısı yalnızca balondur.
- Dalmadıysan rahatsız etmez: video oynamıyorsa ve bilgisayarı kullanıyorsan ya da terminal zaten ekranda görünüyorsa bir süre yalnızca balon çıkar.
- Uyarı, oynayan videonun olduğu ekranda çıkar; video yoksa yaşadığı ekranda.
- Mikrofon kullanılırken ses çıkarmaz. Bilgisayar kilitliyken süreler bekler.
- Çalışan her alt ajan için arkasında küçük bir yavru yürür, iş bitince zıplayıp kaybolur.
- Uyarı yokken art arda tıklarsan canı yanar, sürdürürsen kaçar. 4 saniye dokunmazsan sakinleşir.
- Hızla savurup bırakırsan uçar, yan ekrana da geçebilir; bkz. [Sürükleme ve fırlatma](#sürükleme-ve-fırlatma).
- Arada konuşur: uyurken 1-3 dakikada bir uyanır; vurulunca, sallanınca ve fırlatılınca da bir şey söyler. Susturulmuşken ya da uyarı varken konuşmaz.
- Bilgisayardan uzak kalıp (5 dakika hareketsizlik ya da ekran kilidi) dönünce birden çok oturumdan haber varsa tek balonda özetler: `sbypass 4 dakikadır bekliyor, portfolyo bitti`. Özet balonuna ya da maskota tıklayınca [oturum kartı](#oturum-kartı) açılır. Uzun süre uzak kaldıysan ve haber yoksa "hoş geldin" der.
- Onay, soru, hata ve bitişin sesi ayrıdır. 10 dakikadan uzun süren iş başarıyla bitince bir kez konfeti patlar; Windows'ta animasyonlar kapalıysa konfeti yoktur.
- Fareyi tıklamadan üstünde birkaç kez gezdirirsen gözlerini kapatır, kalp çıkar; canı yanmışsa yatışır.
- Fareyi üstünde yarım saniye kıpırdatmadan tutarsan [oturum kartı](#oturum-kartı) açılır.
- Sağ tıklayınca küçük bir menü açılır, bkz. [Sağ tık menüsü](#sağ-tık-menüsü).

## Denemek için
1. [Son sürümden](https://github.com/SametDrs/masaustu-maskotu/releases/latest) `masaustu-yaratigi-setup.exe` dosyasını indirip çalıştır. İmzasız olduğu için Windows uyarabilir: **Ek bilgi**, sonra **Yine de çalıştır**.
2. Hook sorusuna **Evet** de.
3. Yeni bir Claude Code oturumu aç. Maskot sağ altta belirir, Claude çalışırken gezer.
4. Claude'a onay isteyecek bir iş ver ve başka bir pencereye geç. Önce balon çıkar, 10 saniye sonra maskot ortaya yürür. Beklemeden görmek için **Ayarlar > Dene**.
5. Kaldırmak için Windows'ta **Ayarlar > Uygulamalar > Yüklü uygulamalar**'dan **Masaüstü Maskotu** uygulamasını kaldır; hook'lar da silinir.

## Derleme ve kurulum
Gerekenler: Node.js, Rust ve Tauri 2'nin Windows ön koşulları (C++ derleme araçları, WebView2).

```
npm install
npm run tauri build
```

Kurulum dosyası `src-tauri/target/release/bundle/nsis/` altında oluşur. Kurulum sonunda hook'ların eklenip eklenmeyeceğini sorar; onaylamazsan sonradan **Ayarlar > Claude bağlantısı** bölümünden kurabilirsin.

## Hook'lar
Hook'lar yoksa ya da eksikse ve Antigravity bağlı değilse maskot bunu her sürümde bir kez balonla söyler; tıklarsan Ayarlar açılır. Hiçbir şey kendiliğinden kurulmaz.

Sistem tepsisindeki simgenin menüsünden **Ayarlar**'ı aç. **Claude bağlantısı** satırında:

- **Kur:** `%USERPROFILE%\.claude\settings.json` dosyasına uygulamanın hook'larını ekler. `CLAUDE_CONFIG_DIR` ayarlıysa o klasördeki `settings.json` kullanılır.
- **Kaldır:** yalnızca bu uygulamanın hook'larını siler. `CLAUDE_CONFIG_DIR` ayarlıysa iki dosyayı da temizler.

Aynı satır son olayın ne kadar önce geldiğini gösterir. "Bu açılışta olay gelmedi" tek başına arıza değildir, açık oturum olmayabilir. Claude ayarındaki `disableAllHooks` hook'ları kapatıyorsa bunu da söyler; bu ayarı değiştirmez, proje ve yönetici ayarlarını göremez.

Diğer hook'lar ve ayarlar korunur. Dosya değişmeden önce yanına `settings.json.yedek-<tarih-saat>` adlı bir yedek alınır; en yeni 5 yedek kalır, daha eskileri silinir. Dosya geçerli JSON değilse (yorum satırı da buna dahil) dokunulmaz ve hata gösterilir. Açık Claude Code oturumları değişikliği görmezse yeniden başlat.

Hook'lar kuruluyken uygulama, Claude Code oturumu açılınca ya da sürdürülünce kendiliğinden başlar, son oturum da kapanınca birkaç saniye içinde kapanır. Görmediğin bir "bitti" uyarısı varsa sen görene kadar bekler; maskotu **Ben açana kadar gizle** ile gizlediysen beklemez. Uygulama kapalıyken hook'lar sessizce geçer, sohbette hata göstermez. Tepsiden **Çık** yalnızca bir sonraki oturum açılana kadar geçerlidir. Uygulamayı yeni bir yere kurduysan ya da eski bir sürümden geçtiysen **Ayarlar > Claude bağlantısı** satırındaki **Yeniden kur** düğmesine bas. Bunu yapmazsan eski hook'lar uygulama kapalıyken sohbette hata göstermeye devam eder, 0.1.0'dan geçenlerde alt ajan yavruları da görünmez. 0.6.0 ve öncesinden geçenlerde işe göre pozlar ve kartta süren araç da ancak **Yeniden kur**'dan sonra çalışır.

Uygulamayı kaldırmak hook'ları da siler.

## Antigravity (deneysel)
**Ayarlar > Antigravity bağlantısı > Kur** ile `~/.gemini/config/hooks.json` dosyasına uygulamanın hook'ları eklenir. Dosyadan önce yedek alınır, başka hook'lara dokunulmaz. Uyarı Antigravity'den gelirse ekranda Havai görünür. Antigravity kurulu değilse bağlantı satırı görünmez.

| Durum | `agy` CLI | Masaüstü uygulaması |
|---|---|---|
| Çalışıyor, bitti, soru soruyor | Var | Olmalı, denenmedi |
| Onay bekliyor | **Ayarlar**'daki ayrı anahtarla | Algılanamaz |
| Hata | Var, ama süre aşımı gibi bazı hatalar bildirilmiyor | Aynı |

- Onay anahtarı `agy`'nin durum satırını kullanır. Kendi durum satırın varsa ona dokunmaz ve açılmaz. Durum satırı bildirimleri birbirini geçerse, nadiren, verilmiş bir onay bir sonraki olaya kadar yeniden görünebilir.
- İstem metni, araç içeriği ve e-posta uygulamaya gönderilmez, saklanmaz.
- Yönetici olarak açılmış `agy` görünmeyebilir.
- Hiçbir izin kararı vermez. Uygulama kapalıyken `agy` beklemeden devam eder.
- Alt ajan yavruları Antigravity'de yoktur. Claude Code'un başlattığı `agy` ayrıca uyarı vermez.
- Her hook'ta kısa bir konsol penceresi yanıp sönebilir; bu Antigravity'nin Windows'taki bilinen bir sorunudur.

## Ayarlar
Tepsi simgesinin ya da maskotun sağ tık menüsünden **Ayarlar**'ı aç. Değişiklikler hemen uygulanır.

- **Maskot:** Claude (seçim yapmadıysan bu görünür), Pıtır, Havai ya da kendi eklediğin. **+ Ekle** ile SVG, PNG ya da WebP seçersin (dosya başına en çok 5 MB; PNG ve WebP en çok 4096 × 4096 piksel, SVG kendi `ENTITY` tanımlarını ya da çok fazla `<use>` kopyası içeremez). Eskiden eklediğin bir maskot bu sınırlara uymuyorsa listede nedeniyle durur, gösterilmez; istersen oradan kaldırırsın. Bir görsel yeter; istersen uyku, çalışma, bekleme, bitiş, kızgın ve küs için ayrı görsel verebilirsin. Zıplama, sallanma, `z`, `!` ve tik işaretlerini uygulama ekler.
- **Ses:** aç, kapat, düzeyini ayarla. **Dinle** dört sesi (onay, soru, hata, bitiş) sırayla çalar.
- **Replikler:** uyanınca, vurunca, sallanınca, fırlatılınca ve yere inince söyleyeceği kendi cümlelerin, her satıra bir tane. Her durum için en çok 20 satır, satır başına 80 karakter. Hazır repliklere eklenir, onların yerine geçmez.
- **Videoyu durdur:** kapalıysa maskot videoya hiç dokunmaz.
- **Sabır:** Sakin'de tablodaki süreler iki katına çıkar, Aceleci'de yarıya iner.
- **Kısayol:** `Ctrl+Alt+Y` maskota tıklamakla aynıdır: uyarıyı susturur, oturumun penceresini öne getirir. Uyarı yokken yeniden basınca 10 dakika içinde geldiğin pencereye, örneğin videoya döner. Türkçe klavyede `AltGr+Y` de aynı işi görür.
- **Dalmadıysam bekle:** bilgisayarı kullanırken en çok 2 dakika, terminal görünürken 30 saniye yalnızca balon çıkarır. Yalnızca son klavye ya da fare hareketinin zamanına bakar, ne yazdığını okumaz.
- **Kayıtta ve ekran paylaşımında gizle:** açıkken maskot ve ayarlar penceresi ekran kaydında, paylaşımda ve ekran görüntüsünde çıkmaz, sen görmeye devam edersin. Varsayılan kapalı. Windows izin vermezse ayar kapalıya döner ve nedeni yazar.
- **Alt ajan yavruları:** en çok kaç yavru görüneceği. Kapalı, 2, 4, 8 ya da Sınırsız; varsayılan 4. Fazlası `+3` gibi sayıyla yazılır.
- **Hareket alanı:** görev çubuğunda gezeceği aralık, yüzdeyle. %0-%100 seçilirse ekranın bir ucundan öbürüne gider.
- **Konum:** sürüklediğin maskotu birincil ekrandaki ilk yerine döndürür.
- **Claude bağlantısı:** hook'ların durumunu gösterir, kurar ya da kaldırır.
- **Dene:** bütün tavırları yaklaşık 12 saniyede oynatır, videoya dokunmaz. Maskota tıklamak ya da gerçek bir uyarı denemeyi bitirir.
- **Otomatik güncelle:** varsayılan açık, bkz. [Güncelleme](#güncelleme). Kapalıyken uygulama internete hiç bağlanmaz.
- **Sürüm:** kurulu sürümü gösterir. **Sürümler sayfası** GitHub sayfasını tarayıcıda açar.

`%APPDATA%\com.masaustuyaratigi.app\maskot\claude\` klasöründe `work`, `wait` gibi adlarla kendi görsellerin varsa listede **Claude** yerine **Benim** olarak onlar görünür (geliştirme derlemesinde yalnızca projedeki `maskot/claude/` okunur).

## Oturum kartı
Fareyi maskotun üstünde kıpırdatmadan tutunca açık oturumların listesi çıkar. Her satırda proje, durum ve süre yazar: `portfolyo onay bekliyor 1 dk`, `sbypass çalışıyor 4 dk`. Cevap bekleyenler en üsttedir. Bir araç 10 saniyeden uzun sürerse durum yerine adı ve süresi yazar: `sbypass Bash 12 dk`; komutun kendisi hiç görünmez. Satıra tıklayınca o oturumun penceresi öne gelir; penceresi bulunamayan satır tıklanamaz. Windows Terminal'de oturumun sekmesi de seçilir; Warp'ta da denenir ama bu henüz doğrulanmadı. Sekme bulunamazsa maskot hangi projenin sekmesine bakacağını oturum başına bir kez söyler. Fareyi çekince kart kapanır.

Aynı adlı oturumlar ayırt edilir. `/rename` ile ad verdiysen `portfolyo · Ödeme sayfası`, projeler farklı klasörlerdeyse `iş/portfolyo`, aynı klasörde birden çok oturum varsa `portfolyo 1`, `portfolyo 2` yazar. Numara oturum bitene kadar değişmez. Balon ve özet de aynı adı kullanır. Antigravity oturumlarında verdiğin ad görünmez.

Satırın sonundaki zil yalnızca o oturumun uyarılarını ayarlar. Tıkladıkça değişir:

- **Uyarılar açık:** normal davranış.
- **Yalnızca balon:** maskot ortaya yürümez, ses çıkmaz, video durmaz.
- **Sessiz:** hiç uyarmaz. Cevap bekliyorsa kartta kırmızı zeminle görünür.

Seçim oturum kapanınca silinir.

## Sağ tık menüsü
Maskota sağ tıklayınca **3 dk sonra hatırlat** (yalnızca uyarı varken), **Ayarlar**, **5 dakika sustur**, **30 dakika sustur**, **Ben açana kadar gizle**, **Susturmayı bitir** (yalnızca susturulmuşken) ve **Çık** satırları çıkar. Sağ tık uyarıyı kapatmaz. Menü açıkken maskot yürümez; fareyi çekince ya da yeniden sağ tıklayınca menü kapanır.

## Güncelleme
Uygulama her açılışta GitHub'daki son sürüme bakar. Yenisi varsa arka planda indirir, sakin bir anda sessizce kurup yeniden açılır. Süren bir iş ya da çalışan alt ajan varken kurmaz, iki tur arasını bekler; o oturumdan 2 saat hiç haber gelmezse artık beklemez. Ertelenmiş de olsa bir uyarı, susturma, gizleme, zili değiştirilmiş oturum, deneme, ilk tanışma balonu, açık oturum kartı, sağ tık menüsü ya da ayarlar penceresi varken, video maskot yüzünden dururken, maskot elindeyken ve bıraktıktan sonraki 20 saniyede kurmaz, bekler. Yalnızca bu projenin anahtarıyla imzalanmış paketi kurar. Kurulamayan sürümü 24 saat geçmeden yeniden denemez. İnternet yoksa sessizce geçer. Hook'ların değişmez.

GitHub'a dosya isteğinden başka bir şey gönderilmez. **Ayarlar > Otomatik güncelle** kapalıysa hiç bağlanmaz; ayar dosyası bozuksa ya da okunamıyorsa da bağlanmaz. Beklerken kapatırsan inen paket atılır; yeniden açarsan sonraki açılışta bakar. 0.1.0'da bu özellik yoktur; yeni sürümü bir kez elle kurman gerekir.

## Susturma ve erteleme
Tepsi menüsünde ve maskotun sağ tık menüsünde **5 dakika sustur** ve **30 dakika sustur**. Bu sürede balon, ses ve video durdurma yoktur. Süre bitince kendiliğinden açılır; **Susturmayı bitir** ile erken de açabilirsin. Hâlâ bekleyen uyarılar balondan başlar. Tek bir oturumu susturmak için [oturum kartındaki](#oturum-kartı) zili kullan.

**Ben açana kadar gizle** süresizdir: maskotu ve yavruları gizler, uyarıda da göstermez. Tepsiden **Susturmayı bitir** deyince geri gelir. Uygulama yeniden açılınca sürmez.

Balondaki **3 dk sonra** ya da menüdeki **3 dk sonra hatırlat** yalnızca o uyarıyı 3 dakika gizler; maskot yerine döner, durdurduğu video devam eder. Süre bitince uyarı balondan başlar. İstediğin kadar erteleyebilirsin; bu arada cevap verirsen geri gelmez.

## Sürükleme ve fırlatma
Maskotu farenin sol tuşuyla tutup istediğin yere bırak. Havada kalmaz: paraşütle, hafif sallanarak tam altındaki görev çubuğuna iner; yeni yeri orası olur ve hatırlanır. Çok alçaktan bırakırsan paraşütsüz düşer. İnerken yeniden tutabilirsin. Sürüklemek tıklama sayılmaz. Esc sürüklemeden vazgeçirir.

Hızla savurup bırakırsan elinin hızıyla uçar, paraşütü vardığı yerde açılır. Yanda başka ekran yoksa kenardan seker. Yan ekrana fırlatabilir ya da elinle taşıyabilirsin; indiği ekranda yaşamaya devam eder, uygulama yeniden açılınca da oradadır. O ekran çıkarılırsa birincil ekrana gelir, takılınca geri döner. Windows'ta animasyonlar kapalıysa fırlatma yoktur.

En uzun fırlatman hatırlanır. Rekor kırılınca inişte `3.240 piksel, yeni rekor!` der ve küçük bir konfeti patlar. İlk fırlatma sessizce kaydedilir, 500 pikselin altı sayılmaz. Havada tutarsan ya da uyarı uçuşu keserse o fırlatma sayılmaz.

## Bilinen sınırlar
- Yalnızca Windows 11 ve Claude Code (CLI ile masaüstü uygulamasının yerel oturumları). Bulut oturumları desteklenmiyor. Antigravity desteği deneyseldir.
- Bazı oyunların özel tam ekran modunda maskot görünmeyebilir.
- Hangi ekranda olursa olsun öndeki pencere tam ekransa, uyarı gelene kadar maskot gizlenir.
- Uyarı, maskot başka ekranda yaşasa da videonun olduğu ekranda çıkar; bitince maskot kendi ekranına döner.
- Ekranlar arası geçiş yan yana duran ekranlarda fırlatarak olur; üst üste duranlarda elle taşıman gerekir.
- Oturumun penceresi bulunamazsa o pencereye dönmek algılanmaz; maskota tıklamak yalnızca uyarıyı susturur.
- Geçmiş tutulmaz; oturum kartı yalnızca açık oturumları gösterir.

## Lisans
[MIT](LICENSE). `maskot/claude/` içindeki görseller bu lisansın dışındadır: Claude Code karakterini gösterirler, karakterin hakları Anthropic'indir. Bu proje Anthropic'in değildir ve onun tarafından desteklenmez.
