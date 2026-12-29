using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Emby.Web.GenericEdit;
using Emby.Web.GenericEdit.Common;
using Emby.Web.GenericEdit.Elements;
using Emby.Web.GenericEdit.Validation;
using MediaBrowser.Common;
using MediaBrowser.Common.Configuration;
using MediaBrowser.Controller.Configuration;
using MediaBrowser.Controller.Entities;
using MediaBrowser.Controller.Entities.Movies;
using MediaBrowser.Controller.Entities.TV;
using MediaBrowser.Controller.Library;
using MediaBrowser.Controller.Persistence;
using MediaBrowser.Controller.Plugins;
using MediaBrowser.Model.Attributes;
using MediaBrowser.Model.Entities;
using MediaBrowser.Model.Logging;
using MediaBrowser.Model.Plugins;
using MediaBrowser.Model.Serialization;
using MediaBrowser.Model.Tasks;

namespace SkipMark.Emby
{
    /// <summary>English, or Arabic when the server's display language is Arabic.</summary>
    internal static class Say
    {
        public static bool Arabic
        {
            get
            {
                try
                {
                    var culture = Plugin.Instance.Host.Resolve<IServerConfigurationManager>().Configuration.UICulture ?? "";
                    return culture.StartsWith("ar", StringComparison.OrdinalIgnoreCase);
                }
                catch (Exception)
                {
                    return false;
                }
            }
        }

        public static string It(string english, string arabic) => Arabic ? arabic : english;
    }

    [AttributeUsage(AttributeTargets.Property)]
    public sealed class TitleAttribute : DisplayNameAttribute
    {
        private readonly string english, arabic;

        public TitleAttribute(string english, string arabic)
        {
            this.english = english;
            this.arabic = arabic;
        }

        public override string DisplayName => Say.It(english, arabic);
    }

    [AttributeUsage(AttributeTargets.Property)]
    public sealed class HelpAttribute : DescriptionAttribute
    {
        private readonly string english, arabic;

        public HelpAttribute(string english, string arabic)
        {
            this.english = english;
            this.arabic = arabic;
        }

        public override string Description => Say.It(english, arabic);
    }

    public class Options : EditableOptionsBase
    {
        public const string DefaultUrl = "http://127.0.0.1:8765";

        public override string EditorTitle => "SkipMark";

        public override string EditorDescription => Say.It(
            "Finds where the opening and the end credits begin, so the skip button shows up on time. Everything runs on your own computer.",
            "يكتشف وين تبدأ المقدمة والتتر، عشان يطلع زر التخطي بوقته. كل شي يشتغل على جهازك.");

        // Filled in just before the page is shown, never saved.
        public StatusItem Engine { get; set; }

        public StatusItem LastRun { get; set; }

        public CaptionItem FindCaption { get; set; }

        [Title("Skip the opening", "تخطي المقدمة")]
        [Help("On = SkipMark marks the opening. Needs at least three episodes of the season. Off = SkipMark leaves openings alone and Emby's own intro markers stay as they are.",
            "شغّال = SkipMark يعلّم المقدمة، ويحتاج ثلاث حلقات من الموسم على الأقل. مطفي = ما يلمس المقدمات، وتبقى علامات Emby نفسه مثل ما هي.")]
        public bool Intros { get; set; } = true;

        [Title("Skip the end credits", "تخطي تتر النهاية")]
        [Help("On = SkipMark marks where the end credits begin. Off = it leaves them alone.", "شغّال = SkipMark يعلّم وين يبدأ التتر. مطفي = ما يلمسه.")]
        public bool Credits { get; set; } = true;

        [Title("Movies too", "الأفلام أيضًا")]
        [Help("End credits only. A movie has no opening to compare.", "التتر بس، لأن الفيلم ما عنده حلقات نقارن معها.")]
        public bool Movies { get; set; } = false;

        [Browsable(false)]
        public List<EditorSelectOption> SeriesList { get; set; }

        [Title("Which series", "اختر المسلسل")]
        [Help("Try one series first, then switch to the whole library.", "جرّب على مسلسل واحد أول، وبعدها حوّل على كل المكتبة.")]
        [SelectItemsSource(nameof(SeriesList))]
        public string OnlySeries { get; set; } = "";

        public CaptionItem SaveCaption { get; set; }

        [Title("Save the markers in Emby", "احفظ العلامات في Emby")]
        [Help("On = the skip button uses them. Off = trial: the times are only written to the server log.",
            "شغّال = زر التخطي يستخدمها. مطفي = تجربة، الأوقات تنكتب في سجل الخادم بس.")]
        public bool WriteMarkers { get; set; } = false;

        [Title("Replace markers that are already there", "استبدل العلامات الموجودة")]
        [Help("On = every marker that differs from the result is replaced, after a backup. Off = only fill in what is missing, and repair end markers that sit in the first minute.",
            "شغّال = يستبدل كل علامة تختلف عن نتيجته، وياخذ نسخة من القديم قبلها. مطفي = يعبّي الناقص، ويصلح علامة النهاية إذا كانت بأول دقيقة من الحلقة.")]
        public bool ReplaceExisting { get; set; } = false;

        [Title("Start as soon as I save", "ابدأ الفحص أول ما أحفظ")]
        [Help("For this save only. It also runs by itself every day at 4 in the morning.", "لهالمرة بس. وهو يشتغل لحاله كل يوم الساعة 4 الفجر.")]
        public bool StartAfterSave { get; set; } = false;

        [Title("Scan automatically when new videos arrive", "افحص تلقائيًا عند إضافة فيديوهات جديدة")]
        [Help("On = scans newly added seasons (and movies, if enabled) 2 minutes after imports finish, when saving markers is on. Off = runs on the schedule only.",
            "شغّال = يفحص المواسم الجديدة (والأفلام إذا مفعّلة) تلقائيًا بعد دقيقتين من اكتمال الإضافة لما يكون حفظ العلامات شغّال. مطفي = يشتغل على الجدول بس.")]
        public bool ScanOnNewMedia { get; set; } = true;

        public CaptionItem LinkCaption { get; set; }

        [Title("Engine address", "عنوان المحرك")]
        [Help("The engine is the SkipMark program that reads the videos. Change this only when Emby runs in Docker: http://host.docker.internal:8765",
            "المحرك هو برنامج SkipMark اللي يقرا الفيديو. لا تغيّر العنوان إلا إذا Emby في Docker، واكتب: http://host.docker.internal:8765")]
        public string EngineUrl { get; set; } = DefaultUrl;

        public string Url()
        {
            var url = (EngineUrl ?? "").Trim().TrimEnd('/');
            return url.Length == 0 ? DefaultUrl : url;
        }

        public static bool ValidUrl(string raw)
        {
            var url = (raw ?? "").Trim();
            if (url.Length == 0) return true;
            return Uri.TryCreate(url, UriKind.Absolute, out var uri)
                && (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps)
                && !string.IsNullOrEmpty(uri.Host)
                && string.IsNullOrEmpty(uri.UserInfo);
        }

        protected override void Validate(ValidationContext context)
        {
            if (!ValidUrl(EngineUrl))
                context.AddValidationError(nameof(EngineUrl), Say.It(
                    "The engine address must begin with http://",
                    "عنوان المحرك لازم يبدأ بـ http://"));
        }
    }

    public class Plugin : BasePluginSimpleUI<Options>
    {
        private bool start;

        public static Plugin Instance { get; private set; }

        public IApplicationHost Host { get; }

        public Plugin(IApplicationHost host) : base(host)
        {
            Host = host;
            Instance = this;
        }

        public override string Name => "SkipMark";

        public override string Description => Say.It("The skip button, right on time.", "زر التخطي يطلع بوقته.");

        public override Guid Id => new Guid("5d0c0b0e-6a57-4a0e-9d6b-2f6c1c7f8a11");

        public Options Current => GetOptions();

        /// <summary>Puts the settings page into the server menu, under Advanced, next to the other plugins.</summary>
        protected override void OnCreatePageInfo(PluginPageInfo page)
        {
            base.OnCreatePageInfo(page);
            page.DisplayName = Name;
            page.EnableInMainMenu = true;
            page.MenuIcon = "skip_next";
        }

        protected override Options OnBeforeShowUI(Options o)
        {
            o.Engine = EngineState(o.Url());
            o.LastRun = LastRunState();
            o.FindCaption = new CaptionItem(Say.It("What to find", "وش يكتشف"));
            o.SaveCaption = new CaptionItem(Say.It("Saving", "الحفظ"));
            o.LinkCaption = new CaptionItem(Say.It("Connection", "الاتصال"));
            var all = SeriesPick.All(Host.Resolve<ILibraryManager>());
            var picked = SeriesPick.Find(all, o.OnlySeries);
            o.OnlySeries = picked != null ? SeriesPick.Key(picked) : (o.OnlySeries ?? "").Trim();
            o.SeriesList = SeriesChoices(all, picked == null ? o.OnlySeries : "");
            o.StartAfterSave = false;
            return base.OnBeforeShowUI(o);
        }

        protected override bool OnOptionsSaving(Options o)
        {
            start = o.StartAfterSave;
            o.StartAfterSave = false;
            o.EngineUrl = o.Url();
            o.Engine = o.LastRun = null;
            o.FindCaption = o.SaveCaption = o.LinkCaption = null;
            o.SeriesList = null;
            return base.OnOptionsSaving(o);
        }

        protected override void OnOptionsSaved(Options o)
        {
            base.OnOptionsSaved(o);
            if (!start) return;
            start = false;
            DetectTask.ClearAuto();
            Host.Resolve<ITaskManager>().CancelIfRunningAndQueue<DetectTask>();   // a scan that already runs still has the old choices
        }

        private StatusItem EngineState(string url)
        {
            var title = Say.It("Engine", "المحرك");
            var health = Task.Run(async () =>
            {
                using (var limit = new CancellationTokenSource(TimeSpan.FromSeconds(3)))
                    return await EngineLink.Check(url, Host.Resolve<IJsonSerializer>(), limit.Token).ConfigureAwait(false);
            }).GetAwaiter().GetResult();

            if (health == null)
                return new StatusItem(title, Say.It("No answer at " + url + ". Start SkipMark from the Start menu, then open this page again.",
                    "ما يرد على " + url + ". شغّل SkipMark من قائمة ابدأ، وافتح هالصفحة مرة ثانية."), ItemStatus.Failed);
            if (!string.IsNullOrEmpty(health.problem))
                return new StatusItem(title, health.Why(), health.blocked ? ItemStatus.Failed : ItemStatus.Warning);
            return new StatusItem(title, Say.It("Ready on ", "جاهز على ") + health.device, ItemStatus.Succeeded);
        }

        private StatusItem LastRunState()
        {
            var title = Say.It("Last scan", "آخر فحص");
            var run = Summary.Load(Host.Resolve<IApplicationPaths>(), Host.Resolve<IJsonSerializer>());
            if (run == null) return new StatusItem(title, Say.It("Not yet", "ما اشتغل للحين"), ItemStatus.None);
            if (!string.IsNullOrEmpty(run.error)) return new StatusItem(title, run.when + " · " + run.error, ItemStatus.Failed);
            var marked = run.trial ? Say.It("would be marked (trial)", "بتنحط لها علامات (تجربة)") : Say.It("newly marked", "انحطت لها علامات");
            var text = string.Format(Say.It("{0} · {1} videos: {2} {3}, {4} already fine, {5} nothing found, {6} failed",
                    "{0} · {1} فيديو: {2} {3}، {4} جاهزة من قبل، {5} ما لقى فيها شي، {6} فشلت"),
                run.when, run.videos, run.marked, marked, run.fine, run.nothing, run.failed);
            if (run.cancelled) return new StatusItem(title, text + Say.It(" · stopped before the end", " · توقف قبل ما يخلص"), ItemStatus.Warning);
            return new StatusItem(title, text, run.failed > 0 ? ItemStatus.Warning : ItemStatus.Succeeded);
        }

        private static List<EditorSelectOption> SeriesChoices(BaseItem[] all, string missing)
        {
            var list = new List<EditorSelectOption> { Choice("", Say.It("The whole library", "كل المكتبة")) };
            if (missing.Length > 0) list.Add(Choice(missing, Say.It("Choose again, not found: ", "اختر من جديد، ما لقينا: ") + missing));
            foreach (var same in all.GroupBy(i => i.Name, StringComparer.OrdinalIgnoreCase))
                foreach (var i in same)
                    list.Add(Choice(SeriesPick.Key(i), same.Count() == 1 ? i.Name : i.Name + " (" + i.ProductionYear + ") " + i.Path));
            return list;
        }

        private static EditorSelectOption Choice(string value, string name) =>
            new EditorSelectOption { Value = value, Name = name, IsEnabled = true };
    }

    public class Segment
    {
        public double start { get; set; }
        public double end { get; set; }
        public string confidence { get; set; }
        public string method { get; set; }
    }

    public class Result
    {
        public Segment intro { get; set; }
        public Segment credits { get; set; }
    }

    public class Health
    {
        public bool ok { get; set; }
        public bool blocked { get; set; }
        public string problem { get; set; }
        public string problem_ar { get; set; }
        public string device { get; set; }

        public string Why() => Say.It(problem, string.IsNullOrEmpty(problem_ar) ? problem : problem_ar);
    }

    public class Request
    {
        public string path { get; set; }
        public bool intros { get; set; }
        public bool credits { get; set; }
    }

    /// <summary>What the last scan did, for the settings page.</summary>
    public class Summary
    {
        public string when { get; set; }
        public int videos { get; set; }
        public int marked { get; set; }
        public int fine { get; set; }
        public int nothing { get; set; }
        public int failed { get; set; }
        public bool trial { get; set; }
        public bool cancelled { get; set; }
        public string error { get; set; }

        private static string Place(IApplicationPaths paths) => Path.Combine(paths.PluginConfigurationsPath, "SkipMark", "last-run.json");

        public static Summary Load(IApplicationPaths paths, IJsonSerializer json)
        {
            try
            {
                return json.DeserializeFromString<Summary>(File.ReadAllText(Place(paths)));
            }
            catch (Exception)
            {
                return null;        // no scan yet, or a damaged file
            }
        }

        public void Save(IApplicationPaths paths, IJsonSerializer json)
        {
            when = DateTime.Now.ToString("yyyy-MM-dd HH:mm", System.Globalization.CultureInfo.InvariantCulture);
            Directory.CreateDirectory(Path.GetDirectoryName(Place(paths)));
            File.WriteAllText(Place(paths), json.SerializeToString(this));
        }
    }

    /// <summary>The series a scan is limited to. Saved as its id; older versions saved the name.</summary>
    internal static class SeriesPick
    {
        public static BaseItem[] All(ILibraryManager library) => library
            .GetItemList(new InternalItemsQuery { IncludeItemTypes = new[] { "Series" }, Recursive = true })
            .Where(i => !string.IsNullOrWhiteSpace(i.Name)).OrderBy(i => i.Name, StringComparer.CurrentCultureIgnoreCase).ToArray();

        public static string Key(BaseItem series) => series.Id.ToString("N");

        public static BaseItem Find(BaseItem[] all, string chosen)
        {
            chosen = (chosen ?? "").Trim();
            var byId = all.FirstOrDefault(i => string.Equals(Key(i), chosen, StringComparison.OrdinalIgnoreCase));
            if (byId != null) return byId;
            var byName = all.Where(i => string.Equals(i.Name, chosen, StringComparison.OrdinalIgnoreCase)).ToArray();
            return byName.Length == 1 ? byName[0] : null;      // two shows with one name: the user has to choose
        }
    }

    public static class EngineLink
    {
        public static readonly HttpClient Http = new HttpClient { Timeout = TimeSpan.FromMinutes(30) };

        /// <summary>The engine's own report, or null when nothing usable answers.</summary>
        public static async Task<Health> Check(string url, IJsonSerializer json, CancellationToken cancel, ILogger log = null)
        {
            try
            {
                using (var r = await Http.GetAsync(url + "/health", cancel).ConfigureAwait(false))
                {
                    if (!r.IsSuccessStatusCode) return null;
                    var health = json.DeserializeFromString<Health>(await r.Content.ReadAsStringAsync().ConfigureAwait(false));
                    return health != null && health.ok ? health : null;
                }
            }
            catch (Exception e)
            {
                log?.Error("SkipMark: {0}: {1}", url, e.Message);
                return null;
            }
        }
    }

    internal sealed class AutoScope
    {
        public long[] SeasonIds { get; }
        public long[] EpisodeIds { get; }
        public long[] MovieIds { get; }
        public DateTime CreatedUtc { get; }

        public AutoScope(long[] seasonIds, long[] episodeIds, long[] movieIds)
        {
            SeasonIds = seasonIds;
            EpisodeIds = episodeIds;
            MovieIds = movieIds;
            CreatedUtc = DateTime.UtcNow;
        }
    }

    public class DetectTask : IScheduledTask
    {
        private static readonly object AutoGate = new object();
        private static AutoScope pendingAuto;

        internal static void SetAuto(AutoScope scope)
        {
            lock (AutoGate) pendingAuto = scope;
        }

        internal static void ClearAuto()
        {
            lock (AutoGate) pendingAuto = null;
        }

        private static AutoScope TakeAuto()
        {
            lock (AutoGate)
            {
                var scope = pendingAuto;
                pendingAuto = null;
                return scope != null && DateTime.UtcNow - scope.CreatedUtc < TimeSpan.FromMinutes(2) ? scope : null;
            }
        }

        private readonly ILibraryManager library;
        private readonly IItemRepository repository;
        private readonly IJsonSerializer json;
        private readonly IApplicationPaths paths;
        private readonly ILogger log;

        public DetectTask(ILibraryManager library, IItemRepository repository, IJsonSerializer json,
            IApplicationPaths paths, ILogManager logs)
        {
            this.library = library;
            this.repository = repository;
            this.json = json;
            this.paths = paths;
            log = logs.GetLogger("SkipMark");
        }

        public string Name => Say.It("SkipMark: detect intros and credits", "SkipMark: اكتشف المقدمات والتتر");
        public string Key => "SkipMarkDetect";
        public string Description => Say.It("Analyses videos that have no markers yet.", "يفحص الفيديوهات اللي ما لها علامات.");
        public string Category => "SkipMark";

        public IEnumerable<TaskTriggerInfo> GetDefaultTriggers()
        {
            yield return new TaskTriggerInfo
            {
                Type = TaskTriggerInfo.TriggerDaily,
                TimeOfDayTicks = TimeSpan.FromHours(4).Ticks
            };
        }

        public async Task Execute(CancellationToken cancel, IProgress<double> progress)
        {
            var o = Plugin.Instance.Current;
            var run = new Summary { trial = !o.WriteMarkers };
            try
            {
                await Scan(o, run, cancel, progress).ConfigureAwait(false);
            }
            catch (Exception) when (cancel.IsCancellationRequested)
            {
                run.cancelled = true;
                throw;
            }
            catch (Exception e)
            {
                run.error = e.Message;
                throw;
            }
            finally
            {
                try
                {
                    run.Save(paths, json);
                }
                catch (Exception e)          // only the line on the settings page is lost
                {
                    log.Error("SkipMark: {0}", e.Message);
                }
            }
        }

        private async Task Scan(Options o, Summary run, CancellationToken cancel, IProgress<double> progress)
        {
            var scope = TakeAuto();
            var url = o.Url();
            await CheckEngine(url, cancel).ConfigureAwait(false);   // not usable: fail the task visibly, touch nothing

            List<BaseItem> items;
            if (scope != null)
            {
                items = ScopedItems(o, scope);
            }
            else
            {
                var query = new InternalItemsQuery
                {
                    IncludeItemTypes = o.Movies ? new[] { "Episode", "Movie" } : new[] { "Episode" },
                    Recursive = true
                };
                if (!string.IsNullOrWhiteSpace(o.OnlySeries))
                {
                    var series = SeriesPick.Find(SeriesPick.All(library), o.OnlySeries);
                    if (series == null)          // never fall back to the whole library
                        throw new InvalidOperationException(Say.It("The chosen series was not found in the library. Open the SkipMark settings and choose it again.",
                            "المسلسل المختار ما لقيناه بالمكتبة. افتح إعدادات SkipMark واختره من جديد."));
                    query.IncludeItemTypes = new[] { "Episode" };
                    query.AncestorIds = new[] { series.InternalId };
                }
                items = library.GetItemList(query)
                    .Where(i => !string.IsNullOrEmpty(i.Path) && (i.RunTimeTicks ?? 0) > 0)
                    .OrderBy(i => i.Path, StringComparer.OrdinalIgnoreCase)
                    .ToList();
            }

            int unreachable = 0, answered = 0;
            for (var n = 0; n < items.Count; n++)
            {
                cancel.ThrowIfCancellationRequested();
                progress.Report(100.0 * n / items.Count);
                var item = items[n];
                try
                {
                    run.videos++;
                    var now = repository.GetChapters(item);
                    var wantIntro = o.Intros && item is MediaBrowser.Controller.Entities.TV.Episode && (o.ReplaceExisting || !HasIntro(now));
                    var wantCredits = o.Credits && (o.ReplaceExisting || !HasCredits(now));
                    if (!wantIntro && !wantCredits)
                    {
                        run.fine++;
                        continue;
                    }

                    var found = await Ask(url, item.Path, wantIntro, wantCredits, cancel).ConfigureAwait(false);
                    cancel.ThrowIfCancellationRequested();
                    unreachable = 0;
                    answered++;
                    var intro = wantIntro ? found.intro : null;
                    var credits = wantCredits ? found.credits : null;
                    if (intro == null && credits == null) run.nothing++;
                    else
                    {
                        var applied = Apply(item, intro, credits, o);
                        if (applied == true) run.marked++;
                        else if (applied == false) run.fine++;
                        else run.nothing++;
                    }
                }
                catch (OperationCanceledException) when (cancel.IsCancellationRequested)
                {
                    throw;
                }
                catch (HttpRequestException e)
                {
                    run.failed++;
                    log.Error("SkipMark: {0}: {1}", item.Path, e.Message);
                    if (++unreachable >= 3) throw;   // the engine went away: stop instead of failing the whole library
                }
                catch (Exception e)
                {
                    run.failed++;
                    unreachable = 0;
                    log.Error("SkipMark: {0}: {1}", item.Path, e.Message);
                    // Nothing works, for example because the engine cannot see the media folders: say so instead of failing thousands of files.
                    if (answered == 0 && run.failed >= 20)
                        throw new InvalidOperationException("SkipMark: the first " + run.failed + " files all failed. Last reason: " + e.Message);
                }
            }

            progress.Report(100);
            log.Info("SkipMark: finished. items={0} {1}={2} failed={3}", items.Count,
                o.WriteMarkers ? "written" : "would-write", run.marked, run.failed);
        }

        private List<BaseItem> ScopedItems(Options o, AutoScope scope)
        {
            var list = new List<BaseItem>();
            if (scope.SeasonIds.Length > 0)
                list.AddRange(library.GetItemList(new InternalItemsQuery { IncludeItemTypes = new[] { "Episode" }, AncestorIds = scope.SeasonIds, Recursive = true }));
            if (scope.EpisodeIds.Length > 0)
                list.AddRange(library.GetItemList(new InternalItemsQuery { IncludeItemTypes = new[] { "Episode" }, ItemIds = scope.EpisodeIds, Recursive = true }));
            if (scope.MovieIds.Length > 0 && o.Movies && o.Credits && string.IsNullOrWhiteSpace(o.OnlySeries))
                list.AddRange(library.GetItemList(new InternalItemsQuery { IncludeItemTypes = new[] { "Movie" }, ItemIds = scope.MovieIds, Recursive = true }));
            if (!string.IsNullOrWhiteSpace(o.OnlySeries))
            {
                var series = SeriesPick.Find(SeriesPick.All(library), o.OnlySeries);
                if (series == null)
                    throw new InvalidOperationException(Say.It("The chosen series was not found in the library. Open the SkipMark settings and choose it again.",
                        "المسلسل المختار ما لقيناه بالمكتبة. افتح إعدادات SkipMark واختره من جديد."));
                list = list.Where(i => i is Episode ep && ep.SeriesId == series.InternalId).ToList();
            }
            return list.GroupBy(i => i.InternalId).Select(g => g.First())
                .Where(i => !string.IsNullOrEmpty(i.Path) && (i.RunTimeTicks ?? 0) > 0)
                .OrderBy(i => i.Path, StringComparer.OrdinalIgnoreCase)
                .ToList();
        }

        private async Task CheckEngine(string url, CancellationToken cancel)
        {
            var health = await EngineLink.Check(url, json, cancel, log).ConfigureAwait(false);
            cancel.ThrowIfCancellationRequested();
            if (health == null)
                throw new InvalidOperationException(Say.It("The SkipMark engine does not answer at " + url + ". Start SkipMark on that computer, then run this task again.",
                    "محرك SkipMark ما يرد على " + url + ". شغّل SkipMark على ذاك الجهاز، وأعد المهمة."));
            if (health.blocked)
                throw new InvalidOperationException("SkipMark: " + health.Why());
        }

        private async Task<Result> Ask(string url, string path, bool intros, bool credits, CancellationToken cancel)
        {
            using (var body = new StringContent(json.SerializeToString(new Request { path = path, intros = intros, credits = credits }), Encoding.UTF8, "application/json"))
            using (var r = await EngineLink.Http.PostAsync(url + "/analyze", body, cancel).ConfigureAwait(false))
            {
                var text = await r.Content.ReadAsStringAsync().ConfigureAwait(false);
                if (!r.IsSuccessStatusCode) throw new InvalidOperationException((int)r.StatusCode + " " + text);
                return json.DeserializeFromString<Result>(text);
            }
        }

        private static bool HasIntro(List<ChapterInfo> chapters) =>
            chapters.Any(c => c.MarkerType == MarkerType.IntroStart) && chapters.Any(c => c.MarkerType == MarkerType.IntroEnd);

        /// <summary>End credits in the first minute are a mistake (often 0:00): they count as missing.</summary>
        private static bool HasCredits(List<ChapterInfo> chapters) =>
            chapters.Any(c => c.MarkerType == MarkerType.CreditsStart && c.StartPositionTicks > TimeSpan.TicksPerMinute);

        private bool? Apply(BaseItem item, Segment intro, Segment credits, Options o)
        {
            // Read again: the analysis may have taken minutes, and somebody else may have filled the gap in the meantime.
            var chapters = repository.GetChapters(item);
            var hadBoth = (!o.ReplaceExisting && intro != null && HasIntro(chapters)) || (!o.ReplaceExisting && credits != null && HasCredits(chapters));
            if (!o.ReplaceExisting && HasIntro(chapters)) intro = null;
            if (!o.ReplaceExisting && HasCredits(chapters)) credits = null;

            // Never write a marker that lies outside the video, for example when the file was replaced after the last library scan.
            var length = (item.RunTimeTicks ?? 0) / 1e7;
            if (intro != null && !(intro.start >= 0 && intro.end > intro.start && intro.end < length)) intro = null;
            if (credits != null && !(credits.start > length / 2 && credits.start < length)) credits = null;
            // Together with the markers that stay, the opening must still end before the credits begin.
            var creditsStart = credits != null ? credits.start : chapters.Where(c => c.MarkerType == MarkerType.CreditsStart && c.StartPositionTicks > TimeSpan.TicksPerMinute)
                .Select(c => c.StartPositionTicks / 1e7).DefaultIfEmpty(double.MaxValue).Min();
            if (intro != null && intro.end > creditsStart) intro = null;
            var introEnd = intro != null ? intro.end : chapters.Where(c => c.MarkerType == MarkerType.IntroEnd).Select(c => c.StartPositionTicks / 1e7).DefaultIfEmpty(0).Max();
            if (credits != null && introEnd > credits.start) credits = null;

            var wanted = new List<ChapterInfo>();
            if (intro != null)
            {
                wanted.Add(Marker(MarkerType.IntroStart, intro.start));
                wanted.Add(Marker(MarkerType.IntroEnd, intro.end));
            }
            if (credits != null) wanted.Add(Marker(MarkerType.CreditsStart, credits.start));
            if (wanted.Count == 0) return hadBoth ? (bool?)false : null;

            var write = o.WriteMarkers;
            var replaced = chapters.Where(c => wanted.Any(w => w.MarkerType == c.MarkerType)).ToList();
            if (replaced.Count == wanted.Count && wanted.All(w => replaced.Any(c => c.MarkerType == w.MarkerType &&
                    Math.Abs(c.StartPositionTicks - w.StartPositionTicks) < TimeSpan.TicksPerSecond / 2)))
                return false;                        // already right: no write, no backup line

            log.Info("SkipMark: {0} intro={1} credits={2}{3}", item.Path,
                intro == null ? "-" : intro.start + ">" + intro.end, credits == null ? "-" : credits.start.ToString(),
                write ? "" : " (dry run)");
            if (!write) return true;

            if (replaced.Count > 0) Backup(item, replaced);
            chapters = chapters.Except(replaced).Concat(wanted).ToList();
            chapters = chapters.OrderBy(c => c.StartPositionTicks).ToList();
            for (var i = 0; i < chapters.Count; i++) chapters[i].ChapterIndex = i;
            repository.SaveChapters(item.InternalId, chapters);
            return true;
        }

        private static ChapterInfo Marker(MarkerType type, double seconds)
        {
            return new ChapterInfo { Name = type.ToString(), MarkerType = type, StartPositionTicks = (long)(seconds * 1e7) };
        }

        private void Backup(BaseItem item, List<ChapterInfo> old)
        {
            var dir = Path.Combine(paths.PluginConfigurationsPath, "SkipMark");
            Directory.CreateDirectory(dir);
            var lines = old.Select(c => string.Join("\t", DateTime.UtcNow.ToString("o"), item.InternalId, item.Path,
                c.MarkerType, c.StartPositionTicks));
            File.AppendAllLines(Path.Combine(dir, "replaced-markers.tsv"), lines, Encoding.UTF8);
        }
    }

    /// <summary>Watches for newly added episodes/movies and queues a scoped DetectTask after a quiet window.</summary>
    public sealed class NewMediaWatcher : IServerEntryPoint
    {
        internal static TimeSpan Debounce = TimeSpan.FromMinutes(2);
        internal static TimeSpan WaitScan = TimeSpan.FromMinutes(1);
        internal static TimeSpan AfterRun = TimeSpan.FromSeconds(15);

        private readonly ILibraryManager library;
        private readonly ITaskManager tasks;
        private readonly IJsonSerializer json;
        private readonly ILogger log;
        private readonly object gate = new object();
        private readonly HashSet<long> pendingSeasons = new HashSet<long>();
        private readonly HashSet<long> pendingEpisodes = new HashSet<long>();
        private readonly HashSet<long> pendingMovies = new HashSet<long>();
        private Timer timer;
        private bool waitForFinish;
        private bool disposed;

        public NewMediaWatcher(ILibraryManager library, ITaskManager tasks, IJsonSerializer json, ILogManager logs)
        {
            this.library = library;
            this.tasks = tasks;
            this.json = json;
            log = logs.GetLogger("SkipMark");
        }

        public void Run()
        {
            library.ItemAdded += OnItemAdded;
            tasks.TaskCompleted += OnTaskCompleted;
        }

        public void Dispose()
        {
            library.ItemAdded -= OnItemAdded;
            tasks.TaskCompleted -= OnTaskCompleted;
            Timer old;
            lock (gate)
            {
                disposed = true;
                pendingSeasons.Clear();
                pendingEpisodes.Clear();
                pendingMovies.Clear();
                old = timer;
                timer = null;
            }
            old?.Dispose();
        }

        private static bool Matches(BaseItem item, Options o)
        {
            if (item == null || item.IsVirtualItem || string.IsNullOrEmpty(item.Path)) return false;
            if (!o.ScanOnNewMedia || !o.WriteMarkers) return false;
            if (item is Movie)
                return o.Movies && o.Credits && string.IsNullOrWhiteSpace(o.OnlySeries);
            var ep = item as Episode;
            if (ep == null || (!o.Intros && !o.Credits)) return false;
            var chosen = (o.OnlySeries ?? "").Trim();
            if (chosen.Length == 0) return true;
            var series = ep.Series;
            if (series == null) return true;         // exact check happens when the scan runs
            if (Guid.TryParse(chosen, out _))
                return string.Equals(SeriesPick.Key(series), chosen, StringComparison.OrdinalIgnoreCase);
            return string.Equals(series.Name, chosen, StringComparison.OrdinalIgnoreCase);
        }

        private void OnItemAdded(object sender, ItemChangeEventArgs e)
        {
            try
            {
                var plugin = Plugin.Instance;
                var item = e?.Item;
                if (plugin == null || !Matches(item, plugin.Current)) return;
                lock (gate)
                {
                    if (disposed) return;
                    if (item is Movie) pendingMovies.Add(item.InternalId);
                    else if (item is Episode ep && ep.SeriesId > 0 && ep.ParentId > 0) pendingSeasons.Add(ep.ParentId);
                    else pendingEpisodes.Add(item.InternalId);
                }
                Arm(Debounce);
            }
            catch (Exception ex)
            {
                log.Error("SkipMark: auto-scan watch failed: {0}", ex.Message);
            }
        }

        private void OnTaskCompleted(object sender, TaskCompletionEventArgs e)
        {
            if (e?.Task?.ScheduledTask?.Key != "SkipMarkDetect") return;
            bool rerun;
            lock (gate)
            {
                var wasWaiting = waitForFinish;
                waitForFinish = false;
                rerun = !disposed && wasWaiting && e.Result?.Status == TaskCompletionStatus.Completed;
                if (wasWaiting && !rerun)
                {
                    pendingSeasons.Clear();
                    pendingEpisodes.Clear();
                    pendingMovies.Clear();
                }
            }
            if (rerun) Arm(AfterRun);
        }

        private void Arm(TimeSpan delay)
        {
            lock (gate)
            {
                if (disposed) return;
                waitForFinish = false;
                if (timer == null) timer = new Timer(OnTimer, null, delay, Timeout.InfiniteTimeSpan);
                else timer.Change(delay, Timeout.InfiniteTimeSpan);
            }
        }

        private bool IsDetectRunning() =>
            tasks.ScheduledTasks.Any(t => t?.ScheduledTask?.Key == "SkipMarkDetect" && t.State != TaskState.Idle);

        private bool WaitIfBusy()
        {
            if (library.IsScanRunning)
            {
                Arm(WaitScan);
                return true;
            }
            if (!IsDetectRunning()) return false;
            lock (gate)
            {
                if (disposed) return true;
                waitForFinish = true;
            }
            if (IsDetectRunning()) return true;
            lock (gate)
            {
                if (!waitForFinish) return true;
                waitForFinish = false;
            }
            return false;
        }

        private bool HasPending()
        {
            lock (gate)
            {
                return !disposed && (pendingSeasons.Count > 0 || pendingEpisodes.Count > 0 || pendingMovies.Count > 0);
            }
        }

        private AutoScope TakePending()
        {
            lock (gate)
            {
                if (disposed || (pendingSeasons.Count == 0 && pendingEpisodes.Count == 0 && pendingMovies.Count == 0))
                    return null;
                var scope = new AutoScope(pendingSeasons.ToArray(), pendingEpisodes.ToArray(), pendingMovies.ToArray());
                pendingSeasons.Clear();
                pendingEpisodes.Clear();
                pendingMovies.Clear();
                return scope;
            }
        }

        private void OnTimer(object state)
        {
            try
            {
                if (!HasPending()) return;
                var plugin = Plugin.Instance;
                if (plugin == null) return;
                var o = plugin.Current;
                if (!o.ScanOnNewMedia || !o.WriteMarkers || (!o.Intros && !o.Credits))
                {
                    TakePending();
                    return;
                }
                if (WaitIfBusy()) return;

                var health = Task.Run(async () =>
                {
                    using (var limit = new CancellationTokenSource(TimeSpan.FromSeconds(3)))
                        return await EngineLink.Check(o.Url(), json, limit.Token).ConfigureAwait(false);
                }).GetAwaiter().GetResult();
                if (health == null || health.blocked)
                {
                    TakePending();
                    log.Warn("SkipMark: {0}", "new videos arrived, but the engine is not ready; skipping auto-scan until the next schedule");
                    return;
                }

                // Re-check after the network call so a scan that started meanwhile is never hijacked.
                o = plugin.Current;
                if (!o.ScanOnNewMedia || !o.WriteMarkers || (!o.Intros && !o.Credits))
                {
                    TakePending();
                    return;
                }
                if (WaitIfBusy()) return;

                var scope = TakePending();
                if (scope == null) return;
                log.Info("SkipMark: {0}", "new videos arrived, queueing scan for newly added items");
                DetectTask.SetAuto(scope);
                tasks.QueueIfNotRunning<DetectTask>();
            }
            catch (Exception ex)
            {
                log.Error("SkipMark: auto-scan queue failed: {0}", ex.Message);
            }
        }
    }
}
