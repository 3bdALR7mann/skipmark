using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Reflection;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Emby.Web.GenericEdit;
using Emby.Web.GenericEdit.Common;
using Emby.Web.GenericEdit.Elements;
using Emby.Web.GenericEdit.Elements.List;
using Emby.Web.GenericEdit.Validation;
using MediaBrowser.Common;
using MediaBrowser.Common.Configuration;
using MediaBrowser.Controller.Configuration;
using MediaBrowser.Controller.Entities;
using MediaBrowser.Controller.Entities.Movies;
using MediaBrowser.Controller.Entities.TV;
using MediaBrowser.Controller.Library;
using MediaBrowser.Controller.Net;
using MediaBrowser.Controller.Persistence;
using MediaBrowser.Controller.Plugins;
using MediaBrowser.Controller.Session;
using MediaBrowser.Model.Attributes;
using MediaBrowser.Model.Entities;
using MediaBrowser.Model.Events;
using MediaBrowser.Model.GenericEdit;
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
        private string engineUrl = "";

        public override string EditorTitle => "SkipMark";

        public override string EditorDescription => Say.It(
            "Finds where the opening and the end credits begin, so the skip button shows up on time. Everything runs on your own computer.",
            "يكتشف وين تبدأ المقدمة والتتر، عشان يطلع زر التخطي بوقته. كل شي يشتغل على جهازك.");

        /// <summary>.NET keeps every description in the language in which it was first read, also when the server gets another one.</summary>
        public override IEditObjectContainer CreateEditContainer()
        {
            var page = base.CreateEditContainer();
            foreach (var line in ((EditObjectContainer)page).EditorRoot.EditorItems)
                if (GetType().GetProperty(line.Id ?? "")?.GetCustomAttribute<HelpAttribute>() is HelpAttribute help) line.Description = help.Description;
            return page;
        }

        // Filled in just before the page is shown, never saved.
        public StatusItem Engine { get; set; }

        public StatusItem LastRun { get; set; }

        public GenericItemList Scan { get; set; }

        public CaptionItem FindCaption { get; set; }

        [Title("Skip the opening", "تخطي المقدمة")]
        [Help("On = SkipMark marks the opening. Needs at least three episodes of the season. Off = SkipMark leaves openings alone and Emby's own intro markers stay as they are.",
            "شغّال = SkipMark يعلّم المقدمة، ويحتاج ثلاث حلقات من الموسم على الأقل. مطفي = ما يلمس المقدمات، وتبقى علامات Emby نفسه مثل ما هي.")]
        public bool Intros { get; set; } = true;

        [Title("Also skip the quote after the opening", "تخطي المقولة بعد المقدمة")]
        [Help("Some series show a quotation or the name of the episode on black right after the opening. On = the skip button jumps over it too. Off = it stops before it, so you can read it. Markers that are already there change only when Replace is on.",
            "بعض المسلسلات تعرض بعد المقدمة مقولة أو اسم الحلقة على شاشة سودة. شغّال = زر التخطي يتخطاها بعد. مطفي = يوقف قبلها عشان تقراها. العلامات الموجودة ما تتغير إلا إذا شغّلت الاستبدال.")]
        public bool SkipCard { get; set; } = false;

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

        public CaptionItem EngineCaption { get; set; }

        [Browsable(false)]
        public List<EditorSelectOption> Powers { get; set; }

        [Title("Power", "القوة")]
        [Help("How much of the computer the engine takes. Full = all that nothing else needs, and the scan is over soonest. Medium = about half, and the scan takes up to twice as long. Low = about a quarter: the computer stays quiet, but the scan takes two to four times as long. The result is always the same. A change counts from the next video on.",
            "كم ياخذ المحرك من الجهاز. القصوى = كل اللي ما يحتاجه غيره، والفحص يخلص أسرع. وسط = تقريبًا النص، والفحص ياخذ لين ضعف الوقت. ضعيف = تقريبًا الربع والجهاز يتم هادي، بس الفحص ياخذ من ضعفين لين أربع أضعاف الوقت. النتيجة نفسها بالثلاث. وإذا غيّرتها والفحص شغّال، تبدأ من الحلقة الجاية.")]
        [SelectItemsSource(nameof(Powers))]
        public string Power { get; set; } = "full";

        [Title("Address (optional)", "العنوان (اختياري)")]
        [Help("Leave it empty and SkipMark finds the engine by itself, also when Emby runs in Docker. Only an engine on another port needs it. The engine has to run on the same computer as Emby.",
            "اتركه فاضي وSkipMark يلقى المحرك لحاله، حتى لو Emby في Docker. ما تحتاجه إلا إذا المحرك على منفذ ثاني. والمحرك لازم يكون على نفس جهاز Emby.")]
        public string EngineUrl { get => engineUrl; set => engineUrl = EngineFinder.Written(value); }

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
        private StatusItem engine;          // what the page says about it
        private volatile bool opened;       // the settings page, since Emby was started
        private volatile bool counting;     // the scan that runs is on a page from before that
        private readonly SemaphoreSlim telling = new SemaphoreSlim(1, 1);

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
            opened = true;
            engine = EngineState(o);
            Fill(o);
            o.Scan = new GenericItemList();     // see Counter.Greet
            o.StartAfterSave = false;
            _ = Counter.Greet();
            return base.OnBeforeShowUI(o);
        }

        /// <summary>What the page shows besides the choices. Nothing of it is saved.</summary>
        private void Fill(Options o)
        {
            o.Engine = engine;
            o.LastRun = LastRunState();
            o.FindCaption = new CaptionItem(Say.It("What to find", "وش يكتشف"));
            o.SaveCaption = new CaptionItem(Say.It("Saving", "الحفظ"));
            o.EngineCaption = new CaptionItem(Say.It("Engine", "المحرك"));
            o.Powers = new List<EditorSelectOption>
            {
                Choice("full", Say.It("Full power", "القوة القصوى")), Choice("medium", Say.It("Medium", "وسط")), Choice("low", Say.It("Low", "ضعيف"))
            };
            var all = SeriesPick.All(Host.Resolve<ILibraryManager>());
            var picked = SeriesPick.Find(all, o.OnlySeries);
            o.OnlySeries = picked != null ? SeriesPick.Key(picked) : (o.OnlySeries ?? "").Trim();
            o.SeriesList = SeriesChoices(all, picked == null ? o.OnlySeries : "");
        }

        protected override bool OnOptionsSaving(Options o)
        {
            start = o.StartAfterSave;
            o.StartAfterSave = false;
            o.Engine = o.LastRun = null;
            o.Scan = null;
            o.FindCaption = o.SaveCaption = o.EngineCaption = null;
            o.SeriesList = o.Powers = null;
            return base.OnOptionsSaving(o);
        }

        protected override void OnOptionsSaved(Options o)
        {
            base.OnOptionsSaved(o);
            engine = EngineState(o);
            Fill(o);        // Emby 4.10 builds the page from this when somebody comes back to it after ten minutes, and a list without its choices would lose what was chosen
            if (start || Counter.IsOpen)        // this scan may be over by then, and the result of the one before it would look like its own
                o.LastRun = new StatusItem(Say.It("Last scan", "آخر فحص"), Say.It("The scan has started. Its result comes here when it is over. If it does not, open this page again.",
                    "الفحص بدا، ونتيجته تطلع هني إذا خلص. وإذا ما طلعت، افتح هالصفحة مرة ثانية."), ItemStatus.None);
            if (!start) return;
            start = false;
            var tasks = Host.Resolve<ITaskManager>();       // a scan that already runs still has the old choices
            tasks.CancelIfRunning<AutoDetectTask>();
            tasks.CancelIfRunningAndQueue<DetectTask>();
        }

        private StatusItem EngineState(Options o)
        {
            var title = Say.It("Engine", "المحرك");
            var health = Task.Run(() => EngineLink.Find(o, Host.Resolve<IJsonSerializer>(), CancellationToken.None)).GetAwaiter().GetResult()?.Answer;

            if (health == null)
                return new StatusItem(title, o.EngineUrl.Length == 0
                    ? Say.It("Not found. Start SkipMark from the Start menu, then open this page again.", "ما لقيناه. شغّل SkipMark من قائمة ابدأ، وافتح هالصفحة مرة ثانية.")
                    : Say.It("No answer at " + o.EngineUrl + ". Start SkipMark and open this page again, or clear the address and save to have it found by itself.",
                        "ما يرد على " + o.EngineUrl + ". شغّل SkipMark وافتح هالصفحة مرة ثانية، أو امسح العنوان واحفظ، والإضافة تلقاه لحالها."), ItemStatus.Failed);
            if (!string.IsNullOrEmpty(health.problem))
                return new StatusItem(title, health.Why(), health.blocked ? ItemStatus.Failed : ItemStatus.Warning);
            return new StatusItem(title, Say.It("Ready on ", "جاهز على ") + health.device, ItemStatus.Succeeded);
        }

        internal StatusItem LastRunState()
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

        /// <summary>
        /// Changes the lines about the scan on a settings page that is open. Emby's web client takes this message for the new state of the page and
        /// fills in every choice it holds, so it holds none of them: what somebody has just changed and not saved yet must stay as it is.
        /// </summary>
        internal async Task Tell(bool over)
        {
            if (!opened && !counting && !over) return;      // a page from before Emby was started again may still show the scan that ended with it
            await telling.WaitAsync().ConfigureAwait(false);        // one after the other, or an older line could come last
            try
            {
                var page = (EditObjectContainer)new Options().CreateEditContainer();
                var scan = Counter.Show();
                counting = scan.Count > 0;      // it is on a page now, so it has to go on there
                var lines = new Dictionary<string, object> { [nameof(Options.Scan)] = scan };
                if (over) lines[nameof(Options.LastRun)] = LastRunState();
                page.Object = lines;
                page.DefaultObject = new Dictionary<string, object> { [nameof(Options.OnlySeries)] = "", [nameof(Options.Power)] = "" };      // a list without any value would be emptied
                // Emby waits until every device has taken it, also before it starts again. One that is asleep takes nothing: it is cut off, and comes back later.
                using (var enough = new CancellationTokenSource(TimeSpan.FromSeconds(5)))
                    await Host.Resolve<ISessionManager>().SendMessageToAdminSessions("UIPageInfoChanged", new PageNews { Caption = Name, EditObjectContainer = page }, enough.Token).ConfigureAwait(false);
            }
            catch (Exception e)          // the page shows it when it is opened again
            {
                Host.Resolve<ILogManager>().GetLogger(Name).Debug("SkipMark: {0}", e.Message);
            }
            finally
            {
                telling.Release();
            }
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

    /// <summary>What Emby itself sends when a page changes. PageId and ViewId are the names it gives to the page of a BasePluginSimpleUI.</summary>
    public class PageNews
    {
        public string PageId { get; set; } = "5d0c0b:Settings";
        public string ViewId { get; set; } = "PluginOptionsPageView`1";
        public string ViewType { get; set; } = "RegularPage";
        public string Caption { get; set; }
        public string[] Commands { get; set; } = Array.Empty<string>();
        public EditObjectContainer EditObjectContainer { get; set; }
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
        public bool skip_card { get; set; }
        public string power { get; set; }
    }

    /// <summary>Which of the videos the engine would answer at once.</summary>
    public class Memory
    {
        public List<bool> known { get; set; }
        public List<int> near { get; set; }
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

    /// <summary>The scan that is running, as the settings page shows it: how many videos are done, and when the rest will be.</summary>
    internal static class Counter
    {
        private static readonly TimeSpan Every = TimeSpan.FromSeconds(2);
        private static volatile ScanClock running;
        private static bool episodes;
        private static volatile CancellationTokenSource over;

        /// <summary>A scan is running, or still waits for the engine.</summary>
        public static bool IsOpen => over?.IsCancellationRequested == false;

        /// <summary>A scan begins, and an open settings page follows it until Stop.</summary>
        public static void Open()
        {
            over = new CancellationTokenSource();
            var end = over.Token;
            _ = Task.Run(() => Follow(end));
        }

        public static void Count(ScanClock clock, bool onlyEpisodes)
        {
            episodes = onlyEpisodes;
            running = clock;
        }

        /// <summary>The engine was gone, and gets the same video once more.</summary>
        public static void Again() => running?.Again();

        public static void Stop()
        {
            running = null;
            over.Cancel();
        }

        /// <summary>One line with a bar while a scan runs, otherwise nothing.</summary>
        public static GenericItemList Show()
        {
            var list = new GenericItemList();
            var clock = running;
            if (clock == null) return list;
            var (done, all, left, blind) = clock.Look();
            var what = episodes ? Say.It(all == 1 ? "episode" : "episodes", all % 100 >= 3 && all % 100 <= 10 ? "حلقات" : "حلقة") : Say.It(all == 1 ? "video" : "videos", "فيديو");
            list.Add(new GenericListItem
            {
                StandardIcon = StandardIcons.Loading,
                IconMode = ItemListIconMode.LargeRegular,
                Status = ItemStatus.InProgress,
                PrimaryText = string.Format(Say.It("Running now: {0} of {1} {2}", "شغّال الحين: {0} من {1} {2}"), done, all, what),
                SecondaryText = blind ? null : left == null ? Say.It("Working out the time…", "نحسب الوقت…") : Rest(left.Value),
                HasPercentage = true,
                PercentComplete = all == 0 ? 0 : 100 * done / all
            });
            return list;
        }

        /// <summary>It is a guess, so it is rounded: a time that changes all the time is no help.</summary>
        private static string Rest(double seconds)
        {
            if (seconds < 60) return Say.It("Less than a minute left", "باقي أقل من دقيقة");
            var step = seconds < 10 * 60 ? 1 : seconds < 60 * 60 ? 5 : 10;
            var minutes = step * (int)Math.Round(seconds / 60 / step, MidpointRounding.AwayFromZero);
            var end = new DateTime((long)Math.Round((double)DateTime.Now.AddSeconds(seconds).Ticks / TimeSpan.TicksPerMinute / step) * TimeSpan.TicksPerMinute * step);
            var parts = new List<string>();
            if (minutes >= 60) parts.Add(Say.It(minutes / 60 == 1 ? "1 hour" : minutes / 60 + " hours", Arabic(minutes / 60, "ساعة", "ساعتين", "ساعات")));
            if (minutes % 60 > 0) parts.Add(Say.It(minutes % 60 == 1 ? "1 minute" : minutes % 60 + " minutes", Arabic(minutes % 60, "دقيقة", "دقيقتين", "دقايق")));
            var left = string.Format(Say.It("About {0} left", "باقي تقريبًا {0}"), string.Join(Say.It(" ", " و"), parts));
            if (!KnowsTheTime) return left;
            return left + string.Format(Say.It(" · done around {0}", " · يخلص حوالي {0}"),
                end.ToString(end.Date == DateTime.Today ? "HH:mm" : "yyyy-MM-dd HH:mm", System.Globalization.CultureInfo.InvariantCulture));
        }

        /// <summary>A server in Docker that was not told its time zone has the time of Greenwich, and that is not the time on the wall.</summary>
        private static bool KnowsTheTime => TimeZoneInfo.Local.BaseUtcOffset != TimeSpan.Zero || TimeZoneInfo.Local.SupportsDaylightSavingTime;

        private static string Arabic(int n, string one, string two, string few) => n == 1 ? one : n == 2 ? two : n + " " + (n % 100 >= 3 && n % 100 <= 10 ? few : one);

        /// <summary>
        /// A settings page is being opened, and gets its line when it is there. The line is not in the page from the beginning: Emby keeps what was, and
        /// shows that again to somebody who comes back after ten minutes.
        /// </summary>
        public static async Task Greet()
        {
            await Task.Delay(1000).ConfigureAwait(false);
            if (running != null) await Plugin.Instance.Tell(false).ConfigureAwait(false);
        }

        /// <summary>Keeps an open settings page up to date until the scan is over, and then once more.</summary>
        private static async Task Follow(CancellationToken end)
        {
            var (shown, same) = ("", 0);
            for (var last = false; !last;)
            {
                try
                {
                    await Task.Delay(Every, end).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    last = true;
                }
                var now = string.Concat(Show().Select(l => l.PrimaryText + l.SecondaryText));
                same = now == shown ? same + 1 : 0;
                shown = now;
                if (last || same % 3 == 0) await Plugin.Instance.Tell(last).ConfigureAwait(false);      // the same again for a page that lost its line
            }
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
        public static readonly HttpClient Http = new HttpClient { Timeout = TimeSpan.FromHours(2) };      // for a small computer at low power: an engine that is stuck ends by itself

        /// <summary>Where the engine is, and its own report. Null: nothing usable answers, and trouble gets the reasons.</summary>
        internal static Task<(string Url, Health Answer)?> Find(Options o, IJsonSerializer json, CancellationToken cancel, List<string> trouble = null, TimeSpan? patience = null) =>
            EngineFinder.Find(o.EngineUrl, (url, enough) => Check(url, json, enough, trouble), cancel, patience);

        /// <summary>The engine's own report, or null when nothing usable answers.</summary>
        internal static async Task<Health> Check(string url, IJsonSerializer json, CancellationToken cancel, List<string> trouble = null)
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
                if (trouble != null)
                    lock (trouble) trouble.Add(url + ": " + e.Message);
                return null;
            }
        }
    }

    internal sealed class AutoScope
    {
        public long[] SeasonIds { get; }
        public long[] EpisodeIds { get; }
        public long[] MovieIds { get; }

        public AutoScope(long[] seasonIds, long[] episodeIds, long[] movieIds)
        {
            SeasonIds = seasonIds;
            EpisodeIds = episodeIds;
            MovieIds = movieIds;
        }
    }

    /// <summary>The engine went away, which says nothing about the video that was asked for.</summary>
    internal sealed class EngineGoneException : Exception
    {
        public EngineGoneException(string message, Exception inner = null) : base(message, inner) { }
    }

    /// <summary>The engine could not finish this video now, for example because the file was still being copied.</summary>
    internal sealed class TryAgainException : Exception
    {
        public TryAgainException(string message, Exception inner = null) : base(message, inner) { }
    }

    /// <summary>The scan of the whole library or of the chosen series: every night, or started by hand.</summary>
    public sealed class DetectTask : ScanTask
    {
        public const string Id = "SkipMarkDetect";

        public DetectTask(ILibraryManager library, IItemRepository repository, IJsonSerializer json, IApplicationPaths paths, ILogManager logs)
            : base(library, repository, json, paths, logs) { }

        public override string Name => Say.It("SkipMark: detect intros and credits", "SkipMark: اكتشف المقدمات والتتر");
        public override string Key => Id;
        public override string Description => Say.It("Analyses videos that have no markers yet.", "يفحص الفيديوهات اللي ما لها علامات.");

        public override IEnumerable<TaskTriggerInfo> GetDefaultTriggers()
        {
            yield return new TaskTriggerInfo
            {
                Type = TaskTriggerInfo.TriggerDaily,
                TimeOfDayTicks = TimeSpan.FromHours(4).Ticks
            };
        }

        public override Task Execute(CancellationToken cancel, IProgress<double> progress) => Run(null, false, cancel, progress);
    }

    /// <summary>The scan of what NewMediaWatcher collected. A task of its own, so a scan started by hand can never end up with this short list.</summary>
    public sealed class AutoDetectTask : ScanTask
    {
        public const string Id = "SkipMarkDetectNew";

        public AutoDetectTask(ILibraryManager library, IItemRepository repository, IJsonSerializer json, IApplicationPaths paths, ILogManager logs)
            : base(library, repository, json, paths, logs) { }

        public override string Name => Say.It("SkipMark: newly added videos", "SkipMark: الفيديوهات الجديدة");
        public override string Key => Id;
        public override string Description => Say.It("Starts by itself after new videos arrive. Looks only at those.", "يشتغل لحاله بعد ما توصل فيديوهات جديدة، ويفحصها هي بس.");

        public override IEnumerable<TaskTriggerInfo> GetDefaultTriggers() => Array.Empty<TaskTriggerInfo>();

        public override Task Execute(CancellationToken cancel, IProgress<double> progress) => Run(NewMediaWatcher.Instance, true, cancel, progress);
    }

    public abstract class ScanTask : IScheduledTask
    {
        internal static TimeSpan EngineWait = TimeSpan.FromSeconds(60);
        internal static TimeSpan SecondTry = TimeSpan.FromSeconds(30);
        private static readonly SemaphoreSlim OneScan = new SemaphoreSlim(1, 1);

        private readonly ILibraryManager library;
        private readonly IItemRepository repository;
        private readonly IJsonSerializer json;
        private readonly IApplicationPaths paths;
        private readonly ILogger log;

        protected ScanTask(ILibraryManager library, IItemRepository repository, IJsonSerializer json,
            IApplicationPaths paths, ILogManager logs)
        {
            this.library = library;
            this.repository = repository;
            this.json = json;
            this.paths = paths;
            log = logs.GetLogger("SkipMark");
        }

        public abstract string Name { get; }
        public abstract string Key { get; }
        public abstract string Description { get; }
        public string Category => "SkipMark";

        public abstract IEnumerable<TaskTriggerInfo> GetDefaultTriggers();

        public abstract Task Execute(CancellationToken cancel, IProgress<double> progress);

        /// <summary>onlyNew: just the list that news has collected, instead of everything the settings allow.</summary>
        internal async Task Run(NewMediaWatcher news, bool onlyNew, CancellationToken cancel, IProgress<double> progress)
        {
            await OneScan.WaitAsync(cancel).ConfigureAwait(false);      // the two tasks take turns
            try
            {
                var scope = onlyNew ? news?.TakePending() : null;
                if (onlyNew && scope == null) return;                    // nothing new, for example when started by hand
                try
                {
                    await Report(scope, cancel, progress).ConfigureAwait(false);
                }
                catch (EngineGoneException) when (scope != null)
                {
                    news.GiveBack(scope);
                    throw;
                }
            }
            finally
            {
                OneScan.Release();
            }
        }

        private async Task Report(AutoScope scope, CancellationToken cancel, IProgress<double> progress)
        {
            var o = Plugin.Instance.Current;
            var run = new Summary { trial = !o.WriteMarkers };
            Counter.Open();
            try
            {
                await Scan(o, scope, run, cancel, progress).ConfigureAwait(false);
            }
            catch (Exception) when (cancel.IsCancellationRequested)
            {
                run.cancelled = true;
                cancel.ThrowIfCancellationRequested();      // Emby must see it as stopped, whatever broke off at that moment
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
                Counter.Stop();
            }
        }

        private async Task Scan(Options o, AutoScope scope, Summary run, CancellationToken cancel, IProgress<double> progress)
        {
            var url = await FindEngine(o, cancel).ConfigureAwait(false);    // not usable: fail the task visibly, touch nothing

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

            var clock = new ScanClock(items.Select(i => (i is Episode ? Path.GetDirectoryName(i.Path) : null, i.Width > 2000)));
            Counter.Count(clock, items.All(i => i is Episode));
            _ = Task.Run(() => Survey(items, o, url, clock, cancel));

            int unreachable = 0, answered = 0;
            var again = new List<int>();
            for (var n = 0; n < items.Count; n++)
            {
                cancel.ThrowIfCancellationRequested();
                progress.Report(100.0 * n / items.Count);
                var item = items[n];
                clock.Begin(n, Plugin.Instance.Current.Power);
                try
                {
                    run.videos++;
                    var asked = await One(item, o, run, url, cancel).ConfigureAwait(false);
                    clock.End(true);
                    if (!asked) continue;
                    unreachable = 0;
                    answered++;
                }
                catch (Exception) when (cancel.IsCancellationRequested)      // whatever the broken connection looks like
                {
                    throw;
                }
                catch (EngineGoneException e)        // stop instead of failing the whole library
                {
                    run.failed++;
                    log.Error("SkipMark: {0}: {1}", item.Path, e.Message);
                    throw;
                }
                catch (HttpRequestException e)
                {
                    run.failed++;
                    clock.End(false);
                    log.Error("SkipMark: {0}: {1}", item.Path, e.Message);
                    if (++unreachable >= 3) throw new EngineGoneException(e.Message, e);
                }
                catch (Exception e)
                {
                    run.failed++;
                    unreachable = 0;
                    if (e is TryAgainException) again.Add(n);
                    else clock.End(false);
                    log.Error("SkipMark: {0}: {1}", item.Path, e.Message);
                    // Nothing works, for example because the engine cannot see the media folders: say so instead of failing thousands of files.
                    if (answered == 0 && run.failed >= 20)
                        throw new InvalidOperationException("SkipMark: the first " + run.failed + " files all failed. Last reason: " + e.Message);
                }
            }

            if (again.Count > 0)
            {
                log.Info("SkipMark: once more for {0} videos that could not be finished", again.Count);
                await Task.Delay(SecondTry, cancel).ConfigureAwait(false);
            }
            foreach (var n in again)
            {
                cancel.ThrowIfCancellationRequested();
                clock.Begin(n, Plugin.Instance.Current.Power);
                try
                {
                    await One(items[n], o, run, url, cancel).ConfigureAwait(false);
                    clock.End(true);
                    run.failed--;
                }
                catch (Exception e) when (!cancel.IsCancellationRequested)
                {
                    clock.End(false);
                    log.Error("SkipMark: {0}: {1}", items[n].Path, e.Message);
                    if (e is EngineGoneException) throw;
                }
            }

            progress.Report(100);
            log.Info("SkipMark: finished. items={0} {1}={2} failed={3}", items.Count,
                o.WriteMarkers ? "written" : "would-write", run.marked, run.failed);
        }

        /// <summary>One video from the question to the markers. False = it has all of them, so the engine was not asked.</summary>
        private async Task<bool> One(BaseItem item, Options o, Summary run, string url, CancellationToken cancel)
        {
            var what = Question(item, o);
            if (what == null)
            {
                run.fine++;
                return false;
            }

            what.power = Plugin.Instance.Current.Power;       // the only choice that counts at once, and not from the next scan on
            var found = await Ask(url, what, cancel).ConfigureAwait(false);
            cancel.ThrowIfCancellationRequested();
            var intro = what.intros ? found.intro : null;
            var credits = what.credits ? found.credits : null;
            var applied = intro == null && credits == null ? null : Apply(item, intro, credits, o);
            if (applied == true) run.marked++;
            else if (applied == false) run.fine++;
            else run.nothing++;
            return true;
        }

        /// <summary>What the engine is asked about this video. Null = nothing, it has all its markers.</summary>
        private Request Question(BaseItem item, Options o)
        {
            var now = repository.GetChapters(item);
            var intros = o.Intros && item is Episode && (o.ReplaceExisting || !HasIntro(now));
            var credits = o.Credits && (o.ReplaceExisting || !HasCredits(now));
            return intros || credits ? new Request { path = item.Path, intros = intros, credits = credits, skip_card = o.SkipCard } : null;
        }

        /// <summary>Runs beside the scan and finds out which videos will take time: those the engine is asked about and does not remember.</summary>
        private async Task Survey(List<BaseItem> items, Options o, string url, ScanClock clock, CancellationToken cancel)
        {
            const int AtOnce = 100;
            try
            {
                for (var first = 0; first < items.Count; first += AtOnce)
                {
                    var places = new List<int>();
                    var asked = new List<Request>();
                    for (var n = first; n < items.Count && n < first + AtOnce; n++)
                    {
                        cancel.ThrowIfCancellationRequested();
                        var what = Question(items[n], o);
                        if (what == null)
                        {
                            clock.Learn(n, false);
                            continue;
                        }
                        places.Add(n);
                        asked.Add(what);
                    }
                    if (asked.Count == 0) continue;
                    var answer = await Send<Memory>(url + "/known", asked, cancel).ConfigureAwait(false);
                    for (var i = 0; i < places.Count; i++) clock.Learn(places[i], !answer.known[i], answer.near[i], !asked[i].credits);
                }
            }
            catch (Exception e)          // an older engine, for example: then there is no time, only the count
            {
                clock.GiveUp();
                if (!cancel.IsCancellationRequested) log.Info("SkipMark: no time left can be shown: {0}", e.Message);
            }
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

        private async Task<string> FindEngine(Options o, CancellationToken cancel)
        {
            var trouble = new List<string>();
            var found = await EngineLink.Find(o, json, cancel, trouble, EngineWait).ConfigureAwait(false);
            cancel.ThrowIfCancellationRequested();
            if (found == null)
            {
                foreach (var why in trouble) log.Error("SkipMark: {0}", why);
                throw new EngineGoneException(o.EngineUrl.Length == 0
                    ? Say.It("The SkipMark engine was not found. Start SkipMark on this computer, then run this task again.",
                        "ما لقينا محرك SkipMark. شغّل SkipMark على هالجهاز، وأعد المهمة.")
                    : Say.It("The SkipMark engine does not answer at " + o.EngineUrl + ". Start SkipMark, or clear the address in the settings, then run this task again.",
                        "محرك SkipMark ما يرد على " + o.EngineUrl + ". شغّل SkipMark، أو امسح العنوان من الإعدادات، وأعد المهمة."));
            }
            var (url, health) = found.Value;
            if (health.blocked)
                throw new EngineGoneException("SkipMark: " + health.Why());
            return url;
        }

        /// <summary>A connection that breaks off is no answer: ask again as soon as the engine is there, three times in all.</summary>
        private async Task<Result> Ask(string url, Request what, CancellationToken cancel)
        {
            for (var n = 1; ; n++)
            {
                try
                {
                    return await Send<Result>(url + "/analyze", what, cancel).ConfigureAwait(false);
                }
                catch (HttpRequestException e) when (n < 3 && !cancel.IsCancellationRequested)
                {
                    log.Warn("SkipMark: {0}: {1} Asking again.", what.path, e.Message);
                    if (!await EngineBack(url, cancel).ConfigureAwait(false)) throw new EngineGoneException(e.Message, e);
                    Counter.Again();
                }
                catch (OperationCanceledException e) when (!cancel.IsCancellationRequested)
                {
                    throw new TryAgainException("the engine took too long", e);      // it goes on and keeps the answer for the next question
                }
            }
        }

        private async Task<bool> EngineBack(string url, CancellationToken cancel)
        {
            var clock = System.Diagnostics.Stopwatch.StartNew();
            do
            {
                await Task.Delay(TimeSpan.FromSeconds(2), cancel).ConfigureAwait(false);
                using (var limit = CancellationTokenSource.CreateLinkedTokenSource(cancel))
                {
                    limit.CancelAfter(TimeSpan.FromSeconds(5));
                    var health = await EngineLink.Check(url, json, limit.Token).ConfigureAwait(false);
                    if (health != null) return !health.blocked;
                }
                cancel.ThrowIfCancellationRequested();
            }
            while (clock.Elapsed < EngineWait);
            return false;
        }

        private async Task<T> Send<T>(string url, object what, CancellationToken cancel)
        {
            using (var body = new StringContent(json.SerializeToString(what), Encoding.UTF8, "application/json"))
            using (var r = await EngineLink.Http.PostAsync(url, body, cancel).ConfigureAwait(false))
            {
                var text = await r.Content.ReadAsStringAsync().ConfigureAwait(false);
                if ((int)r.StatusCode == 500) throw new TryAgainException("500 " + text);
                if (!r.IsSuccessStatusCode) throw new InvalidOperationException((int)r.StatusCode + " " + text);
                return json.DeserializeFromString<T>(text);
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

    /// <summary>Collects newly added episodes and movies and starts AutoDetectTask after a quiet window. The list stays here until that task takes it.</summary>
    public sealed class NewMediaWatcher : IServerEntryPoint
    {
        internal static TimeSpan Debounce = TimeSpan.FromMinutes(2);
        internal static TimeSpan WaitScan = TimeSpan.FromMinutes(1);
        internal static TimeSpan AfterRun = TimeSpan.FromSeconds(15);
        internal static TimeSpan EngineRetry = TimeSpan.FromMinutes(2);

        internal static NewMediaWatcher Instance { get; private set; }

        private readonly ILibraryManager library;
        private readonly ITaskManager tasks;
        private readonly IHttpServer web;
        private readonly IJsonSerializer json;
        private readonly ILogger log;
        private readonly object gate = new object();
        private readonly HashSet<long> pendingSeasons = new HashSet<long>();
        private readonly HashSet<long> pendingEpisodes = new HashSet<long>();
        private readonly HashSet<long> pendingMovies = new HashSet<long>();
        private Timer timer;
        private bool waitForFinish;
        private bool toldEngineOff;
        private int givenBack;
        private bool disposed;

        public NewMediaWatcher(ILibraryManager library, ITaskManager tasks, IHttpServer web, IJsonSerializer json, ILogManager logs)
        {
            this.library = library;
            this.tasks = tasks;
            this.web = web;
            this.json = json;
            log = logs.GetLogger("SkipMark");
        }

        public void Run()
        {
            Instance = this;
            library.ItemAdded += OnItemAdded;
            tasks.TaskCompleted += OnTaskCompleted;
            web.WebSocketConnected += OnPageBack;
        }

        public void Dispose()
        {
            library.ItemAdded -= OnItemAdded;
            tasks.TaskCompleted -= OnTaskCompleted;
            web.WebSocketConnected -= OnPageBack;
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

        /// <summary>The scan may have come to its end while a settings page had no connection.</summary>
        private static void OnPageBack(object sender, GenericEventArgs<IWebSocketConnection> e) => _ = Plugin.Instance?.Tell(true);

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
                    if (pendingSeasons.Count == 0 && pendingEpisodes.Count == 0 && pendingMovies.Count == 0)
                    {
                        givenBack = 0;              // a new list: what happened to an older one does not count
                        toldEngineOff = false;
                    }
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
            if (!IsOurs(e?.Task)) return;
            var status = e.Result?.Status;
            var auto = e.Task.ScheduledTask.Key == AutoDetectTask.Id;
            bool rerun;
            lock (gate)
            {
                if (status == TaskCompletionStatus.Completed && auto) givenBack = 0;
                var wasWaiting = waitForFinish;
                waitForFinish = false;
                // Stopping the long scan of the library says nothing about the new videos; stopping their own scan does.
                rerun = !disposed && wasWaiting && (!auto || status == TaskCompletionStatus.Completed || status == TaskCompletionStatus.Failed);
                if (wasWaiting && !rerun)
                {
                    pendingSeasons.Clear();
                    pendingEpisodes.Clear();
                    pendingMovies.Clear();
                }
            }
            if (rerun) Arm(status == TaskCompletionStatus.Completed ? AfterRun : EngineRetry);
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
            tasks.ScheduledTasks.Any(t => IsOurs(t) && t.State != TaskState.Idle);

        private static bool IsOurs(IScheduledTaskWorker t) => t?.ScheduledTask?.Key == DetectTask.Id || t?.ScheduledTask?.Key == AutoDetectTask.Id;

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

        /// <summary>The engine went away during the scan. A video that ends the engine every time must not keep this going for ever.</summary>
        internal void GiveBack(AutoScope scope)
        {
            lock (gate)
            {
                if (disposed) return;
                if (++givenBack > 3)
                {
                    givenBack = 0;
                    log.Warn("SkipMark: {0}", "the engine went away again and again, the new videos wait for the next schedule");
                    return;
                }
                pendingSeasons.UnionWith(scope.SeasonIds);
                pendingEpisodes.UnionWith(scope.EpisodeIds);
                pendingMovies.UnionWith(scope.MovieIds);
            }
            Arm(EngineRetry);
        }

        internal AutoScope TakePending()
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

                var health = Task.Run(() => EngineLink.Find(o, json, CancellationToken.None)).GetAwaiter().GetResult()?.Answer;
                if (health == null || health.blocked)
                {
                    if (!toldEngineOff) log.Warn("SkipMark: {0}", "new videos arrived, but the engine is not ready; they are scanned as soon as it is");
                    toldEngineOff = true;
                    Arm(EngineRetry);
                    return;
                }
                toldEngineOff = false;

                // Re-check after the network call: the settings may have changed, or a scan may have started meanwhile.
                o = plugin.Current;
                if (!o.ScanOnNewMedia || !o.WriteMarkers || (!o.Intros && !o.Credits))
                {
                    TakePending();
                    return;
                }
                if (WaitIfBusy()) return;

                log.Info("SkipMark: {0}", "new videos arrived, queueing scan for newly added items");
                tasks.QueueIfNotRunning<AutoDetectTask>();
            }
            catch (Exception ex)
            {
                log.Error("SkipMark: auto-scan queue failed: {0}", ex.Message);
            }
        }
    }
}
