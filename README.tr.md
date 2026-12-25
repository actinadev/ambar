<div align="center">
  <img src="docs/images/logo.png" width="96" alt="">
  <h1>Ambar</h1>
  <p><b>Küçük oyun ekipleri için sürüm kontrolü</b><br>Sunucu senin bilgisayarın. Kimse kimsenin işini ezmez. Unreal, Unity, Godot ve yapay zekâ ajanları için.<br>Windows ve Linux'ta çalışır.</p>
  <p>
    <a href="https://github.com/actinadev/ambar/releases/latest"><img src="https://img.shields.io/github/v/release/actinadev/ambar?color=f2a33a&label=indir" alt="indir"></a>
    <a href="https://github.com/actinadev/ambar/actions/workflows/ci.yml"><img src="https://github.com/actinadev/ambar/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="#kurulum"><img src="https://img.shields.io/badge/Windows%20%7C%20Linux-f2a33a" alt="Windows | Linux"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/lisans-MIT-f2a33a" alt="MIT"></a>
  </p>
  <p><a href="#kurulum">Kurulum</a> · <a href="#ekibini-kur">Ekibini kur</a> · <a href="#yapay-zekâ-ajanları">Yapay zekâ</a> · <a href="#sorular">Sorular</a> · <a href="README.md">English</a></p>
</div>

![Dosyalar sayfası: önizlemeler, klasörler ve hangi dosyanın kimde kilitli olduğu](docs/images/files-tr.webp)

Arkadaşlarla oyun yapmak, birleştirilemeyen büyük dosyaları elden ele dolaştırmak demek. İki kişi aynı haritayı
değiştirir, birinin bir günlük emeği gider. **Ambar projenin tek bir ortak kopyasını tutar, her sürümü hatırlar ve bir
asset'i aynı anda yalnızca bir kişinin değiştirmesine izin verir.** Ücretsiz, açık kaynak ve kendi bilgisayarında
çalışır. Bulut yok, abonelik yok.

> [!NOTE]
> Ambar 0.1 yeni bir program. [Sıkı test ediliyor](#nasıl-test-ediliyor) ama henüz onunla oyun çıkarmış bir stüdyo yok. Başka bir
> diske yedek al: *Sunucu > Her gün yedekle*.

## Kurulum

### Yapay zekâna kurdur

Bunu Claude Code, Codex, Cursor ya da bilgisayarında komut çalıştırabilen herhangi bir ajana yapıştır:

```text
Bu bilgisayara Ambar'ı kur ve ayarlamama yardım et.
https://github.com/actinadev/ambar/blob/main/INSTALL.md sayfasını adım adım izle.
```

Programı kurar, pencereyi açar, parolanı orada kendin seçersin. Sonra projeni sunucuya senin yerine koyabilir.

### Ya da kendin kur

**Windows:** PowerShell'i aç, bu satırı yapıştır, Enter'a bas. Sonra Başlat menüsünden **Ambar**'ı aç.

```powershell
irm https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.ps1 | iex
```

İstersen [sürümler sayfasından](https://github.com/actinadev/ambar/releases/latest) zip'i indirip içindeki
`ambar.exe` dosyasına çift tıkla. Programın tamamı o tek dosya.

**Linux** (henüz elle denenmedi; uygulama tarayıcıda açılır):

```sh
curl -fsSL https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.sh | sh
```

**macOS** henüz desteklenmiyor: Ambar'ı şimdiye kadar Mac'te kimse denemedi. İlk deneyen olmak istersen [kendin derle](INSTALL.md#step-1-install).

<details>
<summary><b>Bu sayfayı okuyan yapay zekâ ajanları için</b></summary>

[INSTALL.md](INSTALL.md) dosyasını izle ([düz metin](https://raw.githubusercontent.com/actinadev/ambar/main/INSTALL.md), İngilizce). Kısası:

1. Kullanıcı proje mi başlatıyor, davet linki mi var, hesabı mı var, sor.
2. Yukarıdaki satırla kur. Açık olan kabuğunda tam yolu kullan: `~/.ambar/bin/ambar`.
3. Uygulamayı kabuğundan ayrı aç (Windows'ta `Start-Process`). Pencere açıkken komut geri dönmez.
4. Parolayı kullanıcı uygulamaya yazar. Asla isteme.
5. Sonra oyun klasöründe: `ambar --json create`, `ai setup`, `plugin install`; `submit -m "İlk yükleme"` öncesinde
   `status` listesinde gizli dosya var mı bak. Katılan biri için: `ambar --json clone PROJE`.
6. İstenmedikçe port açma, güvenlik duvarını değiştirme, `--lan` ya da `--public` kullanma.

</details>

## Ekibini kur

Biriniz **sunucu** olur: dosyaları tutan bilgisayar. Diğerleri bir linkle katılır.

![Bir bilgisayar sunucu olur, arkadaşlar şifreli bağlantıyla ona bağlanır](docs/images/how-tr.svg)

### 1. Sunucuyu kur

Arkadaşların aynı evde değilse önce [Tailscale](https://tailscale.com/download) kur. Küçük gruplar için ücretsiz bir özel ağdır, modem
ayarına dokunmazsın. Arkadaşların da kurar, sen de bilgisayarını onlarla bir kez paylaşırsın:
[Tailscale'in Machines sayfasında](https://login.tailscale.com/admin/machines) *⋯ > Share*. Adım adım hali
[Tailscale rehberinde](docs/TAILSCALE.md) (İngilizce).

Sonra Ambar'ı aç, **Proje paylaş**'ı seç ve tek bir formu doldur. Windows, Ambar bağlantı kabul etsin mi diye sorarsa izin ver. Sonraki sayfada oyun klasörünü seç; Ambar motoru tanır ve paylaşılması gerekmeyen dosyaları dışarıda bırakır.

<img src="docs/images/host-tr.webp" width="640" alt="Proje paylaş: ekip adı, kullanıcı adı, parola ve arkadaşların nasıl bağlanacağı">

### 2. Her arkadaşına bir link gönder

**Ekip** sayfasında **Davet et**'e bas, adını yaz ve linki istediğin yerden gönder. Link yalnızca o kişi için geçerlidir.

<img src="docs/images/invite-tr.webp" width="820" alt="Davet penceresi: ad, yetki ve linkin geçerlilik süresi">

### 3. Arkadaşların katılsın

Tailscale paylaşımını kabul eder, Ambar'ı kurar, **Davetim var**'ı seçip linki yapıştırır ve kendi parolalarını belirlerler. Sonra projenin nereye
ineceğini seçerler.

<img src="docs/images/join-tr.webp" width="640" alt="Davetim var: link, kullanıcı adı ve parola">

## Sıradan bir gün

![Son hali al, kilitle, çalış, gönder](docs/images/day-tr.svg)

Kod ve ayar dosyaları kilit istemez: herkes düzenler, Ambar birleştirir. Kilit; harita, model, doku ve ses gibi
birleştirilemeyen dosyalar içindir. Bunlar sen kilitleyene kadar salt okunur durur, sunucu da başkasından gelen
değişikliği reddeder.

**Ana sayfa** seni bekleyen işleri, yenilikleri ve kimin neyle uğraştığını söyler.

![Ana sayfa: seni bekleyenler, ekipten yeni gelenler, kim neyle uğraşıyor](docs/images/home-tr.webp)

**Değişikliklerim** yaptıklarını paylaşmadan önce gösterir: resimler ve asset'ler yan yana, kod satır satır.

![Değişikliklerim: bir simgenin önceki ve şimdiki hali](docs/images/changes-tr.webp)

**Geçmiş** her sürümü saklar. İstediğine bakar, istediğine dönersin.

![Geçmiş: her gönderim ve dosyaları](docs/images/history-tr.webp)

Bir şey ters giderse: Ambar'ın üzerine yazdığı ya da geri aldığı her şey **Çöp**'e gider, oradan geri alırsın.

## Oyun motoru eklentileri

Editörden çıkmadan kilitle ve gönder. Ana sayfada *Kur*'a bas ya da projede `ambar plugin install` çalıştır.

| Motor | Ne sağlıyor | Neyle denendi |
|---|---|---|
| **Unreal** | Editörün kendi Revision Control menüsünde Ambar: düzenlerken kilitleme, gönderme, geçmiş, durum simgeleri | UE 5.8. 5.4 ve üstü için yazıldı |
| **Unity** | Düzenlerken kilitleme, Project penceresinde işaretler, gönderme penceresi | Gerçek Unity editöründe henüz denenmedi. Deneyen yazarsa seviniriz |
| **Godot** | Panel, kaydederken kilitleme, sağ tık menüsü | Godot 4.8 |

Visual Studio kuruluysa Unreal eklentiyi kendi derler. Değilse UE 5.8 için hazır derlenmiş hali [sürümler sayfasında](https://github.com/actinadev/ambar/releases/latest).
Diğer programlar eklentisiz çalışır: Blender, Photoshop ya da bu listede olmayan bir motor.

## Yapay zekâ ajanları

Projede `ambar ai setup` çalıştır (ya da ajana bırak). Claude Code, Cursor, Codex ve diğerleri artık dikkatli bir ekip
arkadaşı gibi çalışır:

- Bir asset'i değiştirmeden önce kilitlerler, başkasındaysa dururlar.
- Kilitleri ve gönderimleri işaretlidir; ekip "Can (claude-code)" diye görür.
- Üzerine yazdıkları ya da geri aldıkları Çöp'tedir.
- Ambar'ın ajan araçlarıyla (MCP) giriş yapamaz, kişileri yönetemez, kilit kurallarını değiştiremez, başkasının kilidini kıramazlar.

Her komut JSON olarak da cevap verir; hata kodu ve ne yapılacağı içindedir. Ayrıntısı: [docs/AI.md](docs/AI.md) (İngilizce).

## Komut satırı

Aynı program eksiksiz bir komut satırıdır.

| | |
|---|---|
| `ambar status` | Ne değişti, bende ne kilitli, ne yeni |
| `ambar edit Content/Kahraman.uasset` | Kilitle ve yazılabilir yap |
| `ambar sync` | Son hali al |
| `ambar submit -m "Yeni yürüme"` | Paylaş, kilitlerimi bırak |
| `ambar revert YOL` · `ambar restore ID` | Geri al; geri aldığını geri getir |
| `ambar history` · `ambar rollback 41` | Geçmişe bak; o hale dön, göndermeden önce incele |
| `ambar shelve -m "yarım"` | İşi göndermeden sunucuda beklet |
| `ambar host` · `ambar invite AD` | Sunucuyu terminalde çalıştır; birini davet et |
| `ambar backup --to D:\Yedek --daily` | Sunucuyu şimdi ve bundan sonra her gün yedekle |
| `ambar discord connect` | Her gönderimi Discord kanalına yaz |
| `ambar update` | Son sürümü kur |
| `ambar doctor` | Neyin bozuk olduğunu ve nasıl düzeleceğini söyler |

## Diğerlerinden farkı ne?

| | Ambar | Diğer sürüm kontrol sistemleri |
|---|---|---|
| Kimin için | Küçük oyun ekipleri, 2-20 kişi | Her boyda stüdyo |
| Kurulum | Tek form; sunucu senin bilgisayarın | Kurulup bakılması gereken bir sunucu |
| Ekibe katılmak | Bir davet bağlantısı | Ayarlanacak bir hesap ve çalışma alanı |
| Kilitler | Zorunlu; Unreal, Unity ve Godot dosyaları için hazır | Dosya türlerini tanımlayınca zorunlu |
| Yarım kalan iş | Raflar | Raflar ve dallar |
| Yapay zekâ için MCP sunucusu | İçinde | Ayrı |
| Ücret | Ücretsiz ve açık kaynak, MIT | Çoğu zaman yalnız birkaç kişiye kadar ücretsiz |

"Diğerleri" derken stüdyoların kullandığı büyük sistemleri kastediyoruz; onlar da birbirinden farklı. Dal gerekiyorsa,
yüzlerce kişiyseniz ya da terabaytlarınız varsa onlardan biri daha uygun olur.

## Sorular

<details>
<summary><b>Sunucu olan bilgisayar hep açık mı kalmalı?</b></summary>

Son hali almak, kilitlemek ve göndermek için evet. Kilitlediğin dosyada çalışmaya devam edebilirsin. Pencereyi
kapatınca Ambar saatin yanında çalışmayı sürdürür, istersen bilgisayarla birlikte açılır (*Sunucu* sayfası).
</details>

<details>
<summary><b>Sunucunun diski bozulursa ne olur?</b></summary>

Yedek yoksa geçmiş gider; dosyaların şu anki hali herkesin kendi bilgisayarında durur. *Sunucu > Her gün yedekle* her şeyi başka
bir diske kopyalar, sonra her gün kendiliğinden yalnızca yenileri ekler. Disk takılı değilse Ambar söyler.
</details>

<details>
<summary><b>Güvenli mi? Kim girebilir?</b></summary>

Yalnızca davet ettiğin kişiler, kendi adları ve parolalarıyla. Bağlantı şifrelidir, uygulama sunucunu sertifikasından
tanır. Yönetici, *Ekip* sayfasından birini çıkarabilir ya da kaybolan bir bilgisayarın oturumunu kapatabilir. Sunucudaki herkes
bütün projeleri görür. Ayrıntılar ve Ambar'ın korumadığı durumlar [SECURITY.md](SECURITY.md) dosyasında (İngilizce).
</details>

<details>
<summary><b>"Windows kişisel bilgisayarınızı korudu" diyor, neden?</b></summary>

Windows bunu, ücretli sertifikayla imzalanmamış programlarda gösterir; Ambar da imzalı değil. İndirdiğin dosyayı yanındaki
`.sha256` ile karşılaştırabilir ya da [kendin derleyebilirsin](#kendin-derle). Devam etmek için: *Ek bilgi > Yine de çalıştır*.
</details>

<details>
<summary><b>Tailscale olmadan olur mu?</b></summary>

Aynı evde ya da ofisteyseniz olur: *Aynı ev ya da ofis ağı*'nı seç. Modemden port yönlendirmek de çalışır ama o zaman
bütün internet kapıyı çalabilir; önermiyoruz.
</details>

<details>
<summary><b>Ne kadar yer kaplar?</b></summary>

Büyük dosyalar parçalara bölünür, aynı parça bir kez saklanır; büyük bir dosyadaki küçük değişiklik az yer tutar. Eski
sürümler hiç silinmez, yani sunucunun diski zamanla dolar.
</details>

<details>
<summary><b>Henüz ne yapamıyor?</b></summary>

- Dal (branch) ve klasör bazında yetki yok.
- Eski sürümler ayıklanamıyor.
- Sembolik linkler sürümlenmiyor.
</details>

<details>
<summary><b>Nasıl güncellerim?</b></summary>

Yeni sürüm çıkınca Ambar haber verir; *Güncelle*ye basınca kurar ve yeniden başlar. Ya da `ambar update` yaz. Sana sormadan
hiçbir şey kurulmaz, bildirimi *Ayarlar*dan kapatabilirsin. 0.1.0 sürümünde bu yok: onu [yukarıdaki gibi](#kurulum) yeniden
kur; projelerin ve sunucun olduğu gibi kalır.
</details>

<details>
<summary><b>Discord'a haber verebilir mi?</b></summary>

Evet. Sunucu bilgisayarında *Sunucu* sayfasına bir Discord webhook adresi yapıştır. Bundan sonra her gönderim o kanala
yazılır: kim, hangi proje, açıklaması ve dosyaları.
</details>

<details>
<summary><b>Nasıl kaldırırım?</b></summary>

Windows'ta `ambar setup --remove`. Projelerin ve sunucu verilerin yerinde kalır.
</details>

## Nasıl test ediliyor

- 200'den fazla otomatik test. Birinde iki kullanıcı rastgele anlarda düzenler, taşır, siler, kilitler, alır, geri alır ve çöker; her
  adımdan sonra kimsenin tek baytının kaybolmadığı denetlenir.
- `scripts/stress.py` aktarımın ortasında uygulamayı ve sunucuyu öldürür, sonra bütün dosyaları karşılaştırır. Her şeyin
  aynı diskte olduğu bir Windows 11 bilgisayarda, 5.000 küçük dosya ve 1 GB'lık bir dosyayla (erken bir sürümle ölçüldü):

  | | Süre | Aktarılan |
  |---|---|---|
  | İlk gönderim (1,23 GB) | 14 sn | hepsi |
  | İndirme | 23 sn | hepsi |
  | `status`, değişiklik yokken | 0,2 sn | |
  | 1 GB'lık dosyada küçük değişiklik | 1,8 sn | 0,8 MB |

  İki bilgisayar arasında sınırı bağlantı hızınız belirler.
- **Henüz elle denenmeyenler:** ev ağı ve port yönlendirme modları, macOS ve Linux, Unity eklentisinin gerçek Unity'deki hali. Denersen
  [nasıl gittiğini yaz](https://github.com/actinadev/ambar/issues).

Bu sayfadaki resimler gerçek uygulamanın, uydurma bir projeyle çekilmiş hali.

## Kendin derle

[Rust](https://rustup.rs) 1.99 ya da üstüyle:

```sh
git clone https://github.com/actinadev/ambar && cd ambar
cargo build --release --locked -p ambar      # target/release/ambar
```

## Katkı

Hata bildirimi, fikir ve pull request, Türkçe ya da İngilizce, hoş gelir. [CONTRIBUTING.md](CONTRIBUTING.md) ile başla; her şeyin nasıl
çalıştığı [docs/DESIGN.md](docs/DESIGN.md) dosyasında. Güvenlik sorunlarını [özel olarak](SECURITY.md) bildir.

[MIT lisansı](LICENSE).
