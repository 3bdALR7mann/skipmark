<p align="center"><img src="docs/images/banner.png" alt="SkipMark: زر التخطي يطلع بوقته"></p>

<p align="center"><a href="https://github.com/3bdALR7mann/skipmark/releases/latest/download/SkipMark-Setup.exe"><img src="docs/images/download.png" width="300" alt="نزّل SkipMark لويندوز"></a></p>

<p align="center">
<a href="https://github.com/3bdALR7mann/skipmark/releases/latest"><img src="https://img.shields.io/github/v/release/3bdALR7mann/skipmark?color=efb856&labelColor=1a1420" alt="release"></a>
<a href="https://github.com/3bdALR7mann/skipmark/actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/3bdALR7mann/skipmark/build.yml?branch=main&labelColor=1a1420" alt="build"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/3bdALR7mann/skipmark?color=a45a3f&labelColor=1a1420" alt="license"></a>
</p>

<div dir="rtl">

يكتشف مقدمة الحلقة ونهايتها من الفيديو نفسه، ويعطي Emby وJellyfin علامات التخطي.

- **يشتغل على جهازك:** حلقاتك ما تنرفع لأي مكان.
- **ما يعتمد على اللغة:** يكشف مكان الكتابة وما يقراها، ومضبوط على مسلسلات عربية وأجنبية.
- **سريع:** المحرك مكتوب بـRust، وكل اللي يحتاجه داخله. ما يبي Python ولا ffmpeg.
- **يستخدم كرت الشاشة:** وإذا ما لقى كرت مناسب يكمل على المعالج.

![زر تخطي المقدمة في Jellyfin](docs/images/jellyfin-skip-intro.png)

<sub>الصور من مسلسل وهمي اسمه «مدينة الرمال»، مرسوم بالكود للتجربة.</sub>

## التثبيت

![التثبيت بثلاث خطوات](docs/images/install.png)

1. نزّل [ملف التثبيت](https://github.com/3bdALR7mann/skipmark/releases/latest/download/SkipMark-Setup.exe) وشغّله. إذا طلعت لك شاشة SmartScreen، اضغط **More info** وبعدها **Run anyway**، لأن الملف غير موقّع. وقت التثبيت ينزّل نموذج كشف الكتابة (97 ميجا) مرة وحدة.
2. اختر وين تنحط علامة النهاية، وأي إضافة تبي.
3. أعد تشغيل Emby أو Jellyfin، وكمّل من القسم اللي يخصك تحت. في Emby لازم تشغّل **احفظ العلامات في Emby** من إعدادات الإضافة، لأنه مطفي بالبداية.

إذا تركت خيار التشغيل مع ويندوز، يشتغل المحرك مخفي أول ما تدخل على الجهاز. عشان تتأكد إنه شغّال، افتح «حالة SkipMark» من قائمة ابدأ.

- **إضافة Jellyfin:** إذا ما طلع لك خيارها، شغّل ملف التثبيت مرة ثانية واختر التثبيت لكل المستخدمين. وإذا ما طلع بعدها، معناها ما لقى مجلد Jellyfin على هالجهاز، أو ما عنده صلاحية يكتب فيه.
- **بدون Emby أو Jellyfin على نفس الجهاز:** يشتغل عادي، ما يحتاج أي برنامج ثاني.
- **التحديث:** شغّل ملف التثبيت الجديد فوق القديم، وبعدها أعد تشغيل Emby أو Jellyfin.
- **الحذف:** من إعدادات ويندوز، مثل أي برنامج. العلامات اللي انكتبت تبقى.

### إذا صار شي غلط

| اللي يطلع لك | الحل |
|---|---|
| «محرك SkipMark ما يرد» أو `The SkipMark engine does not answer` | غالبًا المحرك طافي. شغّل **SkipMark** من قائمة ابدأ، وبعدها أعد المهمة. إذا كان شغّال، تأكد من عنوان المحرك في الإعدادات |
| ملف التثبيت يقول فيه نسخة ثانية من المحرك | سكّر نافذة النسخة القديمة أو احذفها، واضغط إعادة المحاولة |
| «المسلسل المختار ما لقيناه» أو `The chosen series was not found` | تغيّر المسلسل بالمكتبة. افتح الإعدادات واختره من جديد |
| رسالة فيها `file not found on the engine's computer` | المحرك ما يعرف وين الملفات. شوف [إذا الخادم في Docker](#إذا-الخادم-في-docker) |
| `the first 20 files all failed` | غالبًا المحرك ما يوصل لمجلدات الفيديو. السبب مكتوب بآخر الرسالة |

إذا ركّبته بملف التثبيت، سجل المحرك في `%LOCALAPPDATA%\skipmark\engine.log`.

## إضافة Emby

1. من قائمة إدارة الخادم، تحت **متقدم**، افتح **SkipMark**. أول سطر يقول لك إذا المحرك جاهز.
2. من **اختر المسلسل** حدد مسلسل واحد للتجربة. شغّل **احفظ العلامات في Emby** و**ابدأ الفحص أول ما أحفظ**، واضغط **حفظ**. العلامات الموجودة ما تتبدل إلا إذا شغّلت الاستبدال.
3. إذا عجبتك النتيجة، حوّل **اختر المسلسل** على **كل المكتبة** واحفظ. وبعدها أي حلقات جديدة (أو أفلام إذا مفعّلة) تنضاف للمكتبة، يفحص SkipMark مواسمها الجديدة لحاله بعد دقيقتين من اكتمال الإضافة وفحص المكتبة (لما يكون حفظ العلامات شغّال)، ويشتغل أيضًا كل يوم الساعة 4 الفجر.

![إعدادات SkipMark في Emby](docs/images/emby-settings.png)

| الخيار | بالإنجليزي | معناه |
|---|---|---|
| تخطي المقدمة | Skip the opening | طفّه إذا تخطي المقدمة اللي من Emby نفسه مضبوط عندك. وقتها SkipMark ما يلمس علامات المقدمة |
| تخطي المقولة بعد المقدمة | Also skip the quote after the opening | بعض المسلسلات تعرض بعد المقدمة مقولة أو اسم الحلقة على شاشة سودة. مطفي = زر التخطي يوقف قبلها عشان تقراها. شغّال = يتخطاها بعد |
| تخطي تتر النهاية، الأفلام أيضًا | Skip the end credits, Movies too | وش يكتشف غير المقدمة |
| اختر المسلسل | Which series | مسلسل واحد للتجربة، أو كل المكتبة |
| احفظ العلامات في Emby | Save the markers in Emby | مطفي = تجربة، ما يحفظ العلامات في Emby ويكتب الأوقات في سجل الخادم |
| استبدل العلامات الموجودة | Replace markers that are already there | مطفي = يعبّي الناقص بس. شغّال = إذا علامة وحدة بالفيديو ناقصة أو تبعد عن نتيجته نص ثانية أو أكثر، يستبدل علامات هالفيديو، وياخذ نسخة من القديم قبلها |
| ابدأ الفحص أول ما أحفظ | Start as soon as I save | لهالمرة بس |
| افحص تلقائيًا عند إضافة فيديوهات جديدة | Scan automatically when new videos arrive | شغّال = يفحص المواسم الجديدة (والأفلام إذا مفعّلة) لحاله بعد دقيقتين من اكتمال الإضافة وفحص المكتبة (لما يكون حفظ العلامات شغّال). مطفي = يشتغل على الجدول بس |
| عنوان المحرك | Engine address | لا تغيّره إلا إذا Emby في Docker |

الصفحة تطلع بالعربي إذا لغة خادم Emby عربي، وغيرها بالإنجليزي.

![زر الحلقة التالية في Emby](docs/images/emby-next-episode.png)

<details>
<summary>ملاحظات</summary>

- علامة نهاية بأول دقيقة من الحلقة (مثل 0:00) يعتبرها غلط ويصلحها، حتى لو الاستبدال مطفي.
- النسخة الاحتياطية في `plugins\configurations\SkipMark\replaced-markers.tsv`.
- إذا انقطع الاتصال بالمحرك وقت الفحص، ينتظره لين دقيقة ويعيد نفس الفيديو. وإذا وصلت حلقات جديدة والمحرك طافي، تنتظر بالقائمة وينفحصون أول ما يشتغل. القائمة تضيع إذا انعاد تشغيل Emby، ووقتها يمسكهم فحص الساعة 4 الفجر.
- الفحص التلقائي له مهمة لحاله في المهام المجدولة: **SkipMark: الفيديوهات الجديدة**.
- إذا عندك إضافة ثانية تكتب علامات النهاية، طفّ كشفها التلقائي عشان ما يتعارضون.
- زر Skip Intro يحتاج اشتراك Emby Premiere، وهذا [شرط من Emby نفسه](https://emby.media/support/articles/Intro-Skip.html). زر «الحلقة التالية» طلع لنا على خادم تجربة بدون اشتراك.
- في تطبيقات Emby على Mac وiPad وiPhone (من App Store) أو عبر `app.emby.media`، يمنع Emby فتح إعدادات الإضافات غير الرسمية ويخفيها من القائمة (وقد تظهر رسالة «لضبط» فقط). افتح Emby مباشرة من المتصفح على عنوان الخادم المحلي مثل `http://<IP>:8096` لتعديل إعدادات SkipMark.

</details>

## إضافة Jellyfin

من صفحة الإضافات افتح **SkipMark** واضغط **احفظ وابدأ الفحص**، وبس. الصفحة تقول لك إذا المحرك جاهز ووين وصل الفحص.

![إعدادات SkipMark في Jellyfin](docs/images/jellyfin-settings.png)

## شلون يشتغل

![المقدمة](docs/images/how-intro.png)

![النهاية](docs/images/how-credits.png)

## الفرق بينه وبين Plex

عندك وضعين تختار بينهم وقت التثبيت، والفرق وين تنحط علامة النهاية.

### وضع Plex: نفس توقيته بالضبط

قارنّا علامة النهاية مع العلامات اللي خزّنها Plex نفسه، على 102 حلقة من 102 مسلسل ما دخلت في الضبط. **طلعت مطابقة في الـ102 كلها، والفرق صفر ملي ثانية.** المحرك يحسبها من الفيديو، وما يقرا شي من Plex.

![مطابقة Plex](docs/images/plex-same.png)

### وضع «أول ما تخلص القصة» (`--refine`)

علامة Plex غالبًا تطلع بعد ما يبدأ التتر بكم ثانية. هالخيار يقدّمها لنهاية القصة، فنتيجته تختلف عن Plex عن قصد.

![الفرق على نفس الحلقة](docs/images/plex-vs-refine.png)

### هل هو أفضل من Plex؟

في توقيت علامة النهاية، نعم مع `--refine` على العينة اللي فحصناها. أخذنا 30 حلقة عشوائية من الـ102، وراجعنا صور من قبل وبعد كل علامة:

| العلامة | عند Plex | مع `--refine` |
|---|---|---|
| على نهاية القصة (فرق ثانية أو أقل) | 5 | 29 |
| متأخرة | 23 | 0 |
| بدري | 2 | 1 |

![مقارنة 30 حلقة](docs/images/plex-30-episodes.png)

الحلقات اللي تأخر فيها Plex، نصها متأخر 3.2 ثواني أو أكثر، وأقصاها 7.9 ثانية. أول فحص مع `--refine` كان 27 من 30. صلحنا الحلقتين المتأخرتين وأعدنا الفحص على نفس الحلقات، فرقم 29 مو فحص مستقل.

مو أفضل في كل شي:

- **برامج المقابلات:** ممكن تطلع العلامة بدري مع `--refine`.
- **السرعة:** خيار `--refine` أبطأ من الوضع العادي، لأنه يقارن مع الحلقات المجاورة.
- **العينة:** 30 حلقة بس، وكلها حلقات لقى فيها Plex علامة. مسلسلاتك ممكن تعطي نتيجة ثانية.

## التثبيت اليدوي

طريقة ثانية بدون ملف التثبيت، تشغّل المحرك الأول المكتوب بـPython. نفس النتايج بس أبطأ بواجد. تحتاج [Python](https://www.python.org/downloads/) 3.12 أو أحدث، وffmpeg كامل، يعني معه ffprobe ودعم chromaprint. إذا عندك Emby أو Jellyfin على نفس الجهاز، يستخدم النسخة اللي معاهم.

1. نزّل المشروع من **Code → Download ZIP** وفك الضغط.
2. شغّل `setup.cmd` مرة وحدة، وبعدها `start-engine.cmd --refine` وخله مفتوح. بدون `--refine` تطلع العلامة بتوقيت Plex.
3. نزّل ملف الإضافة من [Releases](../../releases). لـ Emby حط `SkipMark.Emby.dll` في `programdata\plugins`، ولـ Jellyfin حط `SkipMark.Jellyfin.dll` في `plugins\SkipMark`، وأعد التشغيل.

## إذا الخادم في Docker

خل عنوان المحرك `http://host.docker.internal:8765`، وعلّم المحرك وين الملفات على جهازك. افتح ملف اسمه `folders.txt` في `%LOCALAPPDATA%\skipmark`، واكتب سطر لكل مجلد: مساره داخل Docker، وبعده مساره على جهازك.

</div>

```text
/media=H:/series
/movies=D:/movies
```

<div dir="rtl">

احفظ الملف وبس، ما يحتاج تعيد تشغيل المحرك. وهو يسمع على جهازك بس (`127.0.0.1`). جربناه مع Docker Desktop على ويندوز.

## أي ملف أو مجلد

</div>

```bat
cd /d "%LOCALAPPDATA%\Programs\SkipMark\engine"
skipmark.exe "H:\series\Show\Season 01"
skipmark.exe "movie.mkv" --json
skipmark.exe "H:\series\Show" --edl
```

<div dir="rtl">

إذا ثبّته لكل المستخدمين، المجلد هو `%ProgramFiles%\SkipMark\engine`. وأضف `--refine` عشان تطلع نفس نتيجة وضع «أول ما تخلص القصة».

خيار `--edl` يكتب ملف `.edl` جنب كل فيديو لقى فيه مقدمة أو تتر، للمشغلات اللي تدعمه مثل Kodi، وما يكتب فوق ملف موجود. كتابة الملف مجربة، بس ما جربناه داخل Kodi.

## الدقة

### التتر

وضع Plex يتبع طريقته، و[المقارنة فوق](#الفرق-بينه-وبين-plex). المطابقة تعني إن أخطاء Plex تطلع هنا بعد: في حلقات تطلع علامتها متأخرة، وحلقات ما يلقى لها علامة.

### خيار `--refine`

خيار إضافي يرجع غالبًا لأول كرت في التتر، ويستعين بموسيقى النهاية وبالصورة اللي تتكرر في الحلقات المجاورة. غير الـ30 حلقة اللي فوق، راجعنا قبلها هالعينات بالصور، وكانت قبل ما نضيف مقارنة الصورة:

| العينة | بداية التتر |
|---|---|
| 18 حلقة، وحدة من كل مسلسل عربي | 16 صح، و2 بدري حوالي 3 ثواني |
| 12 حلقة من مسلسلات وبرامج ثانية | 9 صح، ووحدة بدري ثانيتين، و2 برامج مقابلات بدري من 6 إلى 35 ثانية |

بعد هالفحص صلحنا وحدة من الحلقتين العربيتين.

تختاره وقت التثبيت: «أول ما تخلص القصة».

### المقدمة

راجعنا بالصور 67 حد (بداية أو نهاية مقدمة) من 38 مسلسل:

| | ضمن ثانية من الحد الصحيح |
|---|---|
| SkipMark | 65 من 67 |
| علامات Plex على نفس الحدود | 19 من 67 |

الحدّين الباقيين نهايات طلعت بدري، وحدة ثانية وشوي والثانية 4 ثواني. يعني يبقى شوي من المقدمة، وما ينقص شي من القصة.

بعض هالحلقات استخدمناها وقت الضبط، فالرقم مو فحص مستقل. جرّب على مسلسل واحد قبل كل المكتبة.

## حدود معروفة

- **مشهد وسط التتر أو بعده:** إذا كان أقصر من 4 إلى 6 ثواني، أو معتم، أو فيه كتابة، أو كانت الأسماء حواليه صعبة القراءة، ممكن ينحسب كله أو جزء منه من التتر. الزر ما يتخطى من نفسه، القرار لك.
- **وقفة طويلة بين أسماء التتر:** إذا ما كان واضح هل هي مشهد، غالبًا ما تدخل في العلامة عشان ما يروح عليك شي من القصة. وقتها يبقى جزء من الأسماء قبل العلامة أو بعدها.
- **الفيلم أو الفيديو المنفرد:** تتر بس. المقدمة تحتاج حلقتين غيرها على الأقل من نفس الموسم.
- **تتر قصير أو كتابته صغيرة وزحمة:** ممكن ما يلقاه أو يطلع متأخر، مثل Plex.
- **برامج المقابلات مع `--refine`:** ممكن يطلع التتر بدري إذا كان على الشاشة هاشتاق أو حسابات.
- **أضواء أو تفاصيل تشبه الكتابة في آخر مشهد:** ممكن تطلع علامة التتر بدري. صارت في حلقة من Vivir sin permiso، وطلعت قبل نهاية القصة بـ82 ثانية. مع `--refine` صارت قبلها بحوالي 5 ثواني، وفي وضع Plex باقية مثل ما هي.
- **صور ثابتة بعد القصة (تكثر في المسلسلات الكورية):** مع `--refine` يبدأ التخطي من الصور إذا الحلقات المجاورة أكدت بدايتها. إذا ما كان واضح وين تخلص القصة، يبدأ متأخر كم ثانية، أو عند الأسماء.
- **آخر مشهد ساكن قبل صور الختام:** إذا كان بنفس مدة الصور وما يتحرك فيه شي، ممكن ينحسب منها ويروح كم ثانية من القصة.
- **مقدمة مدموجة بالمشهد، أو تختلف صورتها وصوتها كل حلقة:** ممكن ما يلقاها.
- **مقدمة قصيرة، مجرد اسم على سواد:** يلقاها إذا تكررت في حلقتين غيرها على الأقل. إذا كان الاسم يتحرك طول الوقت، أو يدخل ببطء، أو يطلع من الشاشة بحركة، ما يحط علامة.
- **مقولة أو اسم الحلقة على شاشة سودة بعد المقدمة:** زر التخطي يوقف قبلها. إذا تبيه يتخطاها، شغّل **تخطي المقولة بعد المقدمة**. وإذا ما أكدتها الحلقات المجاورة، تبقى بدون تخطي.
- **السرعة:** على i9-12900K وRTX 3080 ومع وضع «أول ما تخلص القصة»، المقدمة والتتر مع بعض: أول حلقة من الموسم 10 ثواني من SSD، وحوالي دقيقة من هاردسك خارجي لأنه يسمع الحلقات المجاورة. اللي بعدها حوالي 5 ثواني. وأول حلقة 4K أخذت 43 ثانية من SSD، ودقيقتين وربع من هاردسك خارجي. الوقت يختلف حسب طول التتر ودقة الفيديو وسرعة الهاردسك. وضع Plex أسرع لأنه ما يقارن النهاية مع الحلقات المجاورة. بدون كرت شاشة ياخذ وقت أطول. النتيجة تنحفظ، والفحص الثاني لنفس الحلقة سريع إذا خلص الأول بدون مشاكل، وما تغيّر الملف ولا الحلقات المجاورة ولا الخيارات ولا نسخة البرنامج.
- **الإصدارات:** مجرب على Emby 4.10.3 وJellyfin 12.4. إصدار ثاني ممكن يحتاج إعادة بناء.

## للمطورين

</div>

```bash
export MSYS_NO_PATHCONV=1               # Git Bash: leaves the paths for docker alone
docker run --rm -v "$PWD/rust/native:/native" debian:trixie bash /native/build.sh   # FFmpeg and the other libraries, once
cargo test --manifest-path rust/Cargo.toml
cargo build --release --manifest-path rust/Cargo.toml
dotnet build emby -c Release -o out/emby
dotnet build jellyfin -c Release -o out/jellyfin
mkdir -p out/plugins && cp out/emby/SkipMark.Emby.dll out/jellyfin/SkipMark.Jellyfin.dll out/plugins/
python installer/build.py --version 0.6.0 --plugins out/plugins   # Windows only, both DLLs in out/plugins
python tests/make_demo.py demo          # the invented season used in the pictures
```

<div dir="rtl">

على ويندوز تحتاج Rust نوع `x86_64-pc-windows-gnu` ومعه MinGW-w64. وعلى لينكس المكتبات تنبني كذا، قبل أوامر `cargo`:

</div>

```bash
docker run --rm -e TARGET=linux -e OUT=/native/out-linux -v "$PWD/rust/native:/native" debian:trixie bash /native/build.sh
export SKIPMARK_NATIVE="$PWD/rust/native/out-linux"
```

<div dir="rtl">

المحرك في `rust`، وهو نقل للمحرك الأول اللي بلغة Python في `engine`. الأول باقي كمرجع، والاثنين لازم يعطون نفس الجواب:

</div>

```bash
cargo build --profile quick --example port --manifest-path rust/Cargo.toml
python tests/port_check.py              # the same input for the functions of both engines, equal to the last bit
python tests/odd_files.py out/odd       # films that a recorder, a cut or a strange program left behind
python tests/make_demo.py out/demo && python tests/make_demo.py out/quote --quote
python tests/make_cases.py out/demo out/quote tests/cases       # the films of the recorded answers
rust-anything app replay . --build rust/target/release/skipmark.exe   # the answers of the first engine to 68 commands
python -m unittest discover -s tests -p "test_units.py"          # the first engine itself
```

<div dir="rtl">

الأجوبة المسجلة في `rust/app-cases`، وسجلتها أداة [rust-anything](https://github.com/erkamyaman/rust-anything).

المتغير `SKIPMARK_DEVICE` يحدد كرت الشاشة: `cpu` يطفي كل الكروت، وجزء من اسم الكرت مثل `nvidia` أو `intel` يخليه يستخدم هالكرت بس.

الملفين `tests/emby_e2e.py` و`tests/jf_e2e.py` يجربون الإضافتين داخل حاويات Docker مؤقتة على مسلسل التجربة، ويشغّلون المحرك بنفسهم.

قبل أي إصدار، `tests/library_check.py` يجرب المحرك على مكتبة حقيقية عندك. و`git config core.hooksPath hooks` يمنع رفع تاق الإصدار إذا ما نجح.

## الرخصة

رخصة المشروع GPL-3.0. نموذج كشف الكتابة هو [EAST](https://github.com/argman/EAST)، وينزل وقت التجهيز وما هو موجود داخل المستودع.

المحرك فيه مكتبات [FFmpeg](https://ffmpeg.org) وChromaprint وFFTW وdav1d وlibjpeg-turbo وzlib، ومعه ONNX Runtime وDirectML وVisual C++ من Microsoft. رخصهم تنزل مع البرنامج في مجلد `licenses`.

كشف التتر يتبع أسلوب Plex. المشروع مستقل، وما له علاقة رسمية بـ Plex أو Emby أو Jellyfin.

</div>
