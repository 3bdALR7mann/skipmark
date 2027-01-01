using System.Net.Http.Json;
using System.Text;
using System.Text.Json;
using Jellyfin.Data.Enums;
using Jellyfin.Data.Events;
using Jellyfin.Database.Implementations.Enums;
using MediaBrowser.Common.Configuration;
using MediaBrowser.Common.Plugins;
using MediaBrowser.Controller;
using MediaBrowser.Controller.Dto;
using MediaBrowser.Controller.Entities;
using MediaBrowser.Controller.Entities.Movies;
using MediaBrowser.Controller.Entities.TV;
using MediaBrowser.Controller.Library;
using MediaBrowser.Controller.MediaSegments;
using MediaBrowser.Controller.Plugins;
using MediaBrowser.Model;
using MediaBrowser.Model.MediaSegments;
using MediaBrowser.Model.Plugins;
using MediaBrowser.Model.Serialization;
using MediaBrowser.Model.Tasks;
using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Mvc;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;

namespace SkipMark.Jellyfin;

public class PluginConfiguration : BasePluginConfiguration
{
    private string engineUrl = string.Empty;

    /// <summary>Empty: SkipMark finds the engine by itself.</summary>
    public string EngineUrl { get => engineUrl; set => engineUrl = EngineFinder.Written(value); }

    public bool Intros { get; set; } = true;

    public bool SkipCard { get; set; }

    public bool Credits { get; set; } = true;

    public bool Movies { get; set; }

    /// <summary>How much of the computer the engine takes: full, medium or low.</summary>
    public string Power { get; set; } = "full";

    public static bool ValidUrl(string url) =>
        url.Length == 0
        || (Uri.TryCreate(url, UriKind.Absolute, out var uri)
            && (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps)
            && !string.IsNullOrEmpty(uri.Host)
            && string.IsNullOrEmpty(uri.UserInfo));
}

public class Plugin : BasePlugin<PluginConfiguration>, IHasWebPages
{
    public Plugin(IApplicationPaths paths, IXmlSerializer xml)
        : base(paths, xml)
    {
        Instance = this;
    }

    public static Plugin? Instance { get; private set; }

    public override string Name => "SkipMark";

    public override string Description => "The skip button, right on time.";

    public override Guid Id => new("8b1f6a52-3c0e-4b7d-8f55-6a0f0d1e9c22");

    public IEnumerable<PluginPageInfo> GetPages() =>
        [new PluginPageInfo { Name = Name, EmbeddedResourcePath = "SkipMark.Jellyfin.config.html" }];
}

public class Registrator : IPluginServiceRegistrator
{
    public void RegisterServices(IServiceCollection serviceCollection, IServerApplicationHost applicationHost)
    {
        serviceCollection.AddSingleton<ScanProgress>();
        serviceCollection.AddSingleton<IMediaSegmentProvider, SkipMarkProvider>();
    }
}

public record EngineStatus(bool Ok, bool Blocked, string? Problem, string? Problem_ar, string? Device);

/// <summary>The engine, wherever it is.</summary>
internal static class Engine
{
    public static readonly HttpClient Http = new() { Timeout = TimeSpan.FromHours(2) };      // for a small computer at low power: an engine that is stuck ends by itself

    /// <summary>Its address and what it says about itself. Null: nothing usable answers.</summary>
    public static async Task<(string Url, EngineStatus Answer)?> Find(PluginConfiguration o, CancellationToken cancel) =>
        PluginConfiguration.ValidUrl(o.EngineUrl) ? await EngineFinder.Find(o.EngineUrl, Check, cancel).ConfigureAwait(false) : null;

    /// <summary>The address for a question. It is only looked for when nobody knows it yet.</summary>
    public static async Task<string> Address(PluginConfiguration o, CancellationToken cancel) =>
        EngineFinder.Known(o.EngineUrl) ?? (await Find(o, cancel).ConfigureAwait(false))?.Url ?? throw new HttpRequestException("The engine was not found.");

    private static async Task<EngineStatus?> Check(string url, CancellationToken cancel)
    {
        try
        {
            var status = await Http.GetFromJsonAsync<EngineStatus>(url + "/health", cancel).ConfigureAwait(false);
            return status is { Ok: true } ? status : null;
        }
        catch (Exception)          // whatever it is, no engine can be used there
        {
            return null;
        }
    }
}

/// <summary>Tells the settings page whether the server (not the browser) can reach the engine, and how far the scan is.</summary>
[ApiController]
[Route("SkipMark")]
[Authorize(Policy = "RequiresElevation")]
public class StatusController : ControllerBase
{
    [HttpGet("Status")]
    public async Task<ActionResult<EngineStatus>> Status(CancellationToken cancel) =>
        (await Engine.Find(Plugin.Instance!.Configuration, cancel).ConfigureAwait(false))?.Answer ?? new EngineStatus(false, false, null, null, null);

    [HttpGet("Progress")]
    public ScanState Progress([FromServices] ScanProgress progress) => progress.Now();
}

/// <summary>All = 0: no scan is running. Left: seconds, or null as long as nobody can say. Blind: nobody ever will.</summary>
public record ScanState(int Done, int All, bool Movies, double? Left, bool Blind);

/// <summary>Which of the videos the engine would answer at once.</summary>
public record Memory(bool[] Known, int[] Near);

/// <summary>What the engine is asked about a video.</summary>
public record Question(string path, bool intros, bool credits, bool skip_card, string power)
{
    public static Question About(BaseItem item, PluginConfiguration o) => new(item.Path, o.Intros && item is Episode, o.Credits, o.SkipCard, o.Power);
}

/// <summary>Follows Jellyfin's Media Segment Scan: how many of the videos it asks SkipMark about are done, and how long the rest takes.</summary>
public sealed class ScanProgress
{
    private const string ScanKey = "TaskExtractMediaSegments";
    private readonly ILibraryManager library;
    private readonly ILogger<ScanProgress> log;
    private volatile Scan? scan;

    public ScanProgress(ITaskManager tasks, ILibraryManager library, ILogger<ScanProgress> log)
    {
        this.library = library;
        this.log = log;
        tasks.TaskExecuting += Start;
        tasks.TaskCompleted += Stop;
    }

    public ScanState Now()
    {
        var running = scan;
        // After a change of what to find, Jellyfin asks about other videos than the ones that were counted.
        if (running == null || running.Wanted != Wanted(Plugin.Instance!.Configuration))
        {
            return new ScanState(0, 0, false, null, false);
        }

        var (done, all, left, blind) = running.Clock.Look();
        return new ScanState(done, all, running.Movies, left, blind);
    }

    public void Begin(Guid video)
    {
        var running = scan;
        if (running != null && running.Places.TryGetValue(video, out var n))
        {
            running.Clock.Begin(n, Plugin.Instance!.Configuration.Power);
        }
    }

    public void Again() => scan?.Clock.Again();

    public void End(bool answered) => scan?.Clock.End(answered);

    /// <summary>The scan waits until this is done. It must never throw: the task would stay "running" until the server is started again.</summary>
    private void Start(object? sender, GenericEventArgs<IScheduledTaskWorker> e)
    {
        try
        {
            if (e.Argument.ScheduledTask.Key != ScanKey)
            {
                return;
            }

            var o = Plugin.Instance!.Configuration;
            var videos = Videos(o);
            var places = new Dictionary<Guid, int>();
            for (var n = 0; n < videos.Count; n++)
            {
                places[videos[n].Id] = n;
            }

            var clock = new ScanClock(videos.Select(v => (v is Episode ? Path.GetDirectoryName(v.Path) : null, v.Width > 2000)));
            var running = new Scan(clock, places, videos.Any(v => v is Movie), Wanted(o));
            scan = running;
            _ = Task.Run(() => Survey(running, videos, o));
        }
        catch (Exception x)
        {
            log.LogWarning(x, "SkipMark: the videos of this scan could not be counted.");
        }
    }

    private void Stop(object? sender, TaskCompletionEventArgs e)
    {
        if (e.Task.ScheduledTask.Key == ScanKey)
        {
            scan = null;
        }
    }

    /// <summary>The same videos Jellyfin will ask SkipMark about.</summary>
    private List<BaseItem> Videos(PluginConfiguration o)
    {
        var kinds = new List<BaseItemKind>();
        if (o.Intros || o.Credits)
        {
            kinds.Add(BaseItemKind.Episode);
        }

        if (o.Movies && o.Credits)
        {
            kinds.Add(BaseItemKind.Movie);
        }

        if (kinds.Count == 0)
        {
            return [];                      // without any kind the library would return everything
        }

        var folders = new Dictionary<Guid, bool>();
        bool On(BaseItem video)
        {
            var folder = video.ParentId.Equals(Guid.Empty) ? video.Id : video.ParentId;
            return folders.TryGetValue(folder, out var on)
                ? on
                : folders[folder] = !library.GetLibraryOptions(video).DisabledMediaSegmentProviders.Contains("SkipMark", StringComparer.OrdinalIgnoreCase);
        }

        return library.GetItemList(new InternalItemsQuery
        {
            IncludeItemTypes = [.. kinds],
            MediaTypes = [MediaType.Video],
            IsVirtualItem = false,
            IncludeOwnedItems = true,
            Recursive = true,
            DtoOptions = DtoOptions.StoredColumnsOnly,
            SkipDeserialization = true
        }).Where(v => v.IsFileProtocol && !string.IsNullOrEmpty(v.Path) && On(v)).ToList();
    }

    /// <summary>Runs beside the scan and finds out which videos will take time: those the engine does not remember.</summary>
    private async Task Survey(Scan running, List<BaseItem> videos, PluginConfiguration o)
    {
        const int AtOnce = 100;
        var places = new List<int>();
        for (var n = 0; n < videos.Count && scan == running; n++)
        {
            if (File.Exists(videos[n].Path))
            {
                places.Add(n);
            }
            else
            {
                running.Clock.Drop(n);      // Jellyfin does not ask about it either
            }
        }

        try
        {
            var engine = await Engine.Find(Plugin.Instance!.Configuration, CancellationToken.None).ConfigureAwait(false);
            while (engine == null && scan == running)       // the scan goes on when it is there
            {
                await Task.Delay(TimeSpan.FromSeconds(5)).ConfigureAwait(false);
                engine = await Engine.Find(Plugin.Instance!.Configuration, CancellationToken.None).ConfigureAwait(false);
            }

            for (var first = 0; first < places.Count && scan == running; first += AtOnce)
            {
                var asked = places.Skip(first).Take(AtOnce).ToList();
                using var body = new StringContent(JsonSerializer.Serialize(asked.Select(n => Question.About(videos[n], o))), Encoding.UTF8, "application/json");
                using var reply = await Engine.Http.PostAsync(engine!.Value.Url + "/known", body).ConfigureAwait(false);
                reply.EnsureSuccessStatusCode();
                var answer = await reply.Content.ReadFromJsonAsync<Memory>().ConfigureAwait(false);
                for (var i = 0; i < asked.Count; i++)
                {
                    running.Clock.Learn(asked[i], !answer!.Known[i], answer.Near[i], !o.Credits);
                }
            }
        }
        catch (Exception e)          // an older engine, for example: then there is no time, only the count
        {
            running.Clock.GiveUp();
            log.LogInformation("SkipMark: no time left can be shown: {Reason}", e.Message);
        }
    }

    private static (bool Intros, bool Credits, bool Movies) Wanted(PluginConfiguration o) => (o.Intros, o.Credits, o.Movies);

    private sealed record Scan(ScanClock Clock, Dictionary<Guid, int> Places, bool Movies, (bool Intros, bool Credits, bool Movies) Wanted);
}

public record Segment(double Start, double End, string? Confidence, string? Method);

public record Result(Segment? Intro, Segment? Credits);

public class SkipMarkProvider(ILibraryManager library, ScanProgress progress, ILogger<SkipMarkProvider> log) : IMediaSegmentProvider
{
    private static readonly TimeSpan EngineWait = TimeSpan.FromSeconds(60);
    private static readonly TimeSpan NoWait = TimeSpan.FromMinutes(5);
    private static long noWaitUntil;                  // waited for in vain: the rest of the library must not wait as long, one by one

    public string Name => "SkipMark";

    public ValueTask<bool> Supports(BaseItem item) =>
        ValueTask.FromResult(item is Episode || (item is Movie && Plugin.Instance!.Configuration.Movies));

    public Task CleanupExtractedData(Guid itemId, CancellationToken cancellationToken) => Task.CompletedTask;

    public async Task<IReadOnlyList<MediaSegmentDto>> GetMediaSegments(
        MediaSegmentGenerationRequest request, CancellationToken cancellationToken)
    {
        var answered = false;
        progress.Begin(request.ItemId);
        try
        {
            var found = await Find(request, cancellationToken).ConfigureAwait(false);
            answered = true;
            return found;
        }
        finally
        {
            progress.End(answered);
        }
    }

    private async Task<IReadOnlyList<MediaSegmentDto>> Find(MediaSegmentGenerationRequest request, CancellationToken cancellationToken)
    {
        var item = library.GetItemById(request.ItemId);
        if (string.IsNullOrEmpty(item?.Path))
        {
            return [];
        }

        var o = Plugin.Instance!.Configuration;
        var what = Question.About(item, o);
        if (!what.intros && !what.credits)
        {
            return [];
        }

        // StringContent (not PostAsJsonAsync) so the request carries a Content-Length instead of being chunked.
        using var body = new StringContent(JsonSerializer.Serialize(what), Encoding.UTF8, "application/json");
        using var reply = await Send(o, body, cancellationToken).ConfigureAwait(false);
        if (!reply.IsSuccessStatusCode)
        {
            // Throwing (not returning an empty list) keeps "engine failed" distinct from "nothing found".
            var text = await reply.Content.ReadAsStringAsync(cancellationToken).ConfigureAwait(false);
            throw new HttpRequestException($"SkipMark engine {(int)reply.StatusCode}: {text}");
        }

        var found = await reply.Content.ReadFromJsonAsync<Result>(cancellationToken).ConfigureAwait(false);
        var list = new List<MediaSegmentDto>();
        // Nothing outside the video, for example when the file was replaced after the last library scan.
        var length = item.RunTimeTicks is > 0 ? item.RunTimeTicks.Value / (double)TimeSpan.TicksPerSecond : double.MaxValue;
        var credits = what.credits ? found?.Credits : null;
        if (credits != null)
        {
            credits = credits with { End = Math.Min(credits.End, length) };
            if (credits.Start <= 0 || credits.End <= credits.Start || (length < double.MaxValue && credits.Start <= length / 2))
            {
                credits = null;
            }
        }

        var intro = what.intros ? found?.Intro : null;
        if (intro != null && (intro.Start < 0 || intro.End <= intro.Start || intro.End >= length || (credits != null && intro.End > credits.Start)))
        {
            intro = null;
        }

        if (intro != null)
        {
            list.Add(Make(item.Id, MediaSegmentType.Intro, intro));
        }

        if (credits != null)
        {
            list.Add(Make(item.Id, MediaSegmentType.Outro, credits));
        }

        log.LogInformation("SkipMark: {Path} intro={Intro} credits={Credits}", item.Path, intro, credits);
        return list;
    }

    private async Task<HttpResponseMessage> Send(PluginConfiguration o, HttpContent body, CancellationToken cancel)
    {
        if (!PluginConfiguration.ValidUrl(o.EngineUrl))
        {
            throw new HttpRequestException($"The SkipMark engine address is not valid: {o.EngineUrl}");
        }

        // A connection that breaks off is no answer: ask again as soon as the engine is there, three times in all.
        for (var n = 1; ; n++)
        {
            try
            {
                var reply = await Engine.Http.PostAsync(await Engine.Address(o, cancel).ConfigureAwait(false) + "/analyze", body, cancel).ConfigureAwait(false);
                Volatile.Write(ref noWaitUntil, 0);
                return reply;
            }
            catch (HttpRequestException e) when (!cancel.IsCancellationRequested)
            {
                if (n < 3 && Environment.TickCount64 >= Volatile.Read(ref noWaitUntil))
                {
                    log.LogWarning("SkipMark: {Reason} Asking again.", e.Message);
                    if (await EngineBack(o, cancel).ConfigureAwait(false))
                    {
                        progress.Again();
                        continue;
                    }

                    Volatile.Write(ref noWaitUntil, Environment.TickCount64 + (long)NoWait.TotalMilliseconds);
                }

                throw new HttpRequestException(
                    o.EngineUrl.Length == 0
                        ? "The SkipMark engine was not found. Start SkipMark on this computer, then run the scan again."
                        : $"The SkipMark engine does not answer at {o.EngineUrl}. Start SkipMark, or clear the address in the settings, then run the scan again.",
                    e);
            }
        }
    }

    private static async Task<bool> EngineBack(PluginConfiguration o, CancellationToken cancel)
    {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        do
        {
            await Task.Delay(TimeSpan.FromSeconds(2), cancel).ConfigureAwait(false);
            var found = await Engine.Find(o, cancel).ConfigureAwait(false);
            if (found != null)
            {
                return !found.Value.Answer.Blocked;
            }

            cancel.ThrowIfCancellationRequested();
        }
        while (clock.Elapsed < EngineWait);
        return false;
    }

    private static MediaSegmentDto Make(Guid item, MediaSegmentType type, Segment s) => new()
    {
        Id = Guid.NewGuid(),
        ItemId = item,
        Type = type,
        StartTicks = (long)(s.Start * TimeSpan.TicksPerSecond),
        EndTicks = (long)(s.End * TimeSpan.TicksPerSecond)
    };
}
