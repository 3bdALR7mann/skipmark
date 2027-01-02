<div dir="rtl">

# للمطورين

هني كل اللي يحتاجه اللي يبي يبني SkipMark بنفسه أو يعدّل عليه. اللي يبي يركّبه بس، يكفيه [الصفحة الرئيسية](../README.md).

## وين كل شي

| المجلد | شنو فيه |
|---|---|
| `rust` | المحرك: `skipmark.exe` لسطر الأوامر و`skipmark-server.exe` للإضافات |
| `rust/native` | سكربت بناء المكتبات (FFmpeg وغيرها)، وطبقة C اللي توصلها بـRust |
| `emby` و`jellyfin` | الإضافتين، بلغة C#‎ |
| `shared` | كود C#‎ مشترك بين الإضافتين |
| `installer` | ملف التثبيت (Inno Setup) |
| `engine` | المحرك الأول بلغة Python، باقي كمرجع |
| `tests` | الفحوص |

## شنو تحتاج

- **للمحرك:** لغة Rust ‏1.89 أو أحدث، وعلى ويندوز نوع `x86_64-pc-windows-gnu` ومعه MinGW-w64. وبرنامج Docker يبني المكتبات مرة وحدة.
- **للإضافتين:** حزمة ‎.NET SDK 10 من مايكروسوفت.
- **لأوامر Python:** نسخة 3.12 أو أحدث مع `pip install -r requirements.txt`، وffmpeg كامل لمسلسل التجربة والفحوص. وفحص الملفات الغريبة `odd_files.py` يمشي على ffmpeg 5.1 اللي يجي مع Emby، لأن 7.1 يختلف ببعض الملفات.

## البناء

</div>

```bash
export MSYS_NO_PATHCONV=1               # Git Bash: leaves the paths for docker alone
docker run --rm -v "$PWD/rust/native:/native" debian:trixie bash /native/build.sh   # FFmpeg and the other libraries, once
cargo test --manifest-path rust/Cargo.toml
cargo build --release --manifest-path rust/Cargo.toml
dotnet build emby -c Release -o out/emby
dotnet build jellyfin -c Release -o out/jellyfin
mkdir -p out/plugins && cp out/emby/SkipMark.Emby.dll out/jellyfin/SkipMark.Jellyfin.dll out/plugins/
python installer/build.py --version 0.7.0 --plugins out/plugins   # Windows only, both DLLs in out/plugins
python tests/make_demo.py demo          # the invented season used in the pictures
```

<div dir="rtl">

المحرك اللي تبنيه يبي بنفس مجلده ملفات ما تنبني معه. وبدون أول اثنين يكتب السبب ويسكّر:

- **نموذج كشف الكتابة** `east_public.pb`: ينزّله `python engine/get_model.py` بمجلد `engine`، فانسخه من هناك.
- **مكتبة ONNX Runtime** نسخة 1.24 أو أحدث: `onnxruntime.dll` على ويندوز و`libonnxruntime.so` على لينكس.
- **على ويندوز** خذ المكتبة من حزمة `Microsoft.ML.OnnxRuntime.DirectML` وحط معها `DirectML.dll`، وإلا يقرا الكتابة على المعالج بس. وتحتاج بعد أربعة ملفات من Visual C++‎: `msvcp140.dll` و`msvcp140_1.dll` و`vcruntime140.dll` و`vcruntime140_1.dll`. خلها نفس نسخة ملف التثبيت (14.44)، لأن القديمة تطيّح المكتبة.

أو حدد مكان أول اثنين بـ`EAST_MODEL` و`SKIPMARK_ONNX`. والأسهل على ويندوز: شغّل `installer/build.py`، وتلقى المكتبات كلها بـ`out/payload/app/engine`.

وعلى لينكس المكتبات تنبني جذي، قبل أوامر `cargo`:

</div>

```bash
docker run --rm -e TARGET=linux -e OUT=/native/out-linux -v "$PWD/rust/native:/native" debian:trixie bash /native/build.sh
export SKIPMARK_NATIVE="$PWD/rust/native/out-linux"
```

<div dir="rtl">

المحرك على لينكس ينبني وتمشي فحوص الكود عليه بـGitHub، بس ما يستخدم كرت الشاشة، وما جربناه مع سيرفر كامل.

## الفحوص

المحرك في `rust` نقل للمحرك الأول اللي في `engine`. الأول باقي كمرجع، والاثنين لازم يعطون نفس الجواب:

</div>

```bash
cargo build --profile quick --example port --manifest-path rust/Cargo.toml
python tests/port_check.py              # the same input for the functions of both engines, equal to the last bit
python tests/odd_files.py out/odd       # films that a recorder, a cut or a strange program left behind
python tests/make_demo.py out/demo && python tests/make_demo.py out/quote --quote
python tests/make_cases.py out/demo out/quote tests/cases       # the films of the recorded answers
python tests/server_check.py rust/target/release/skipmark-server.exe out/server tests/cases/media   # the same questions to the servers of both engines
python tests/emby_e2e.py out/demo       # the Emby plugin in a throwaway container
python tests/jf_e2e.py out/demo         # the Jellyfin plugin in a throwaway container
python -m unittest discover -s tests -p "test_units.py"          # the first engine itself
```

<div dir="rtl">

- أجوبة المحرك الأول على 68 أمر مسجلة في `rust/app-cases`، وشلون تنعاد على المحرك الجديد مكتوب بأول `tests/make_cases.py`.
- فحص الإضافتين (`emby_e2e.py` و`jf_e2e.py`) يشغّل المحرك بنفسه، بس على ويندوز ومع Docker. وشغّل قبله `installer/build.py` و`python engine/get_model.py`، لأنه ياخذ المحرك من `out/payload` والنموذج من `engine`.
- قبل أي إصدار، `tests/library_check.py` يجرب المحرك على مكتبة حقيقية عندك، بأمرين: `names` ومعها مجلد مكتبتك، وبعدها `times`. ويبي ملف `tests/library_set.json` تكتب فيه الأوقات الصح لـ20 حلقة على الأقل، وشكله مكتوب بأول السكربت. وهالأمر، مرة وحدة، يمنع رفع تاق الإصدار إذا ما نجح الفحص:

</div>

```bash
git config core.hooksPath hooks
```

<div dir="rtl">

## تشغيل المحرك الأول (Python)

طريقة يدوية بدون ملف التثبيت. نفس النتايج بس أبطأ وايد، واختيار القوة والوقت الباقي ما يشتغلون معه. تحتاج Python 3.12 أو أحدث، وffmpeg كامل، يعني معه ffprobe ودعم chromaprint. وإذا عندك Emby أو Jellyfin على نفس الجهاز، يستخدم النسخة اللي معاهم.

1. نزّل المشروع من زر **Code**، واختر **Download ZIP** وفك الضغط.
2. شغّل `setup.cmd` مرة وحدة، وبعدها `start-engine.cmd --refine` وخله مفتوح. بدون <code dir="ltr">--refine</code> تطلع العلامة بتوقيت Plex.
3. نزّل ملف الإضافة من [صفحة الإصدارات](https://github.com/3bdALR7mann/skipmark/releases/latest)، وحطه بمكانه، وأعد تشغيل السيرفر:

| الملف | مكانه المعتاد على ويندوز |
|---|---|
| `SkipMark.Emby.dll` | <code dir="ltr">%APPDATA%\Emby-Server\programdata\plugins</code> |
| `SkipMark.Jellyfin.dll` | <code dir="ltr">%ProgramData%\Jellyfin\Server\plugins\SkipMark</code> |

## متغيرات مفيدة

المتغير `SKIPMARK_DEVICE` يحدد كرت الشاشة للمحرك الجديد: `cpu` يطفي كل الكروت، وجزء من اسم الكرت مثل `nvidia` أو `intel` يخليه يستخدم هالكرت بس. وإذا ما فيه كرت بهالاسم، يستخدم الكل.

وفيه ثلاث غيره: `SKIPMARK_THREADS` لعدد الخيوط اللي ياخذها من المعالج، و`SKIPMARK_MEMORY` لذاكرة الجهاز بالميجا إذا تبيه يحسبها أقل، و`SKIPMARK_CACHE` لمجلد النتايج المحفوظة.

## الرخصة

رخصة المشروع [GPL-3.0](../LICENSE). رخص المكتبات اللي داخل المحرك تنزل مع البرنامج في مجلد `licenses`. ونموذج كشف الكتابة من مشروع [EAST](https://github.com/argman/EAST).

</div>
