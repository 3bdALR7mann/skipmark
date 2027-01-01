#nullable enable
using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;

namespace SkipMark
{
    /// <summary>
    /// Finds the engine, so that nobody has to write its address: on this computer, or around it when the media server runs in Docker Desktop.
    /// </summary>
    internal static class EngineFinder
    {
        private static readonly string[] Usual = { "http://127.0.0.1:8765", "http://host.docker.internal:8765" };

        /// <summary>An engine that works hard answers sooner than this. Windows takes two seconds to say that nobody is there.</summary>
        private static readonly TimeSpan Patience = TimeSpan.FromSeconds(4);

        private static volatile string? last;

        /// <summary>The address of an engine that is somewhere else. Empty: it is to be found, also where an older version has saved one of the usual places.</summary>
        public static string Written(string? url)
        {
            var own = (url ?? "").Trim().TrimEnd('/');
            return Usual.Contains(own, StringComparer.OrdinalIgnoreCase) ? "" : own;
        }

        /// <summary>The written address, or else the place where the engine answered last. Null: it has not been found yet.</summary>
        public static string? Known(string? url)
        {
            var own = Written(url);
            return own.Length > 0 ? own : last;
        }

        /// <summary>
        /// Where the engine is, and its answer. Null: there is none. All places are asked at once, and the first answer counts.
        /// ask gives nothing when it is not the engine that answers, and it never throws.
        /// </summary>
        public static async Task<(string Url, T Answer)?> Find<T>(string? url, Func<string, CancellationToken, Task<T?>> ask, CancellationToken cancel) where T : class
        {
            var own = Written(url);
            using (var enough = CancellationTokenSource.CreateLinkedTokenSource(cancel))
            {
                enough.CancelAfter(Patience);
                var asked = (own.Length > 0 ? new[] { own } : Usual)
                    .Select(async place => (Url: place, Answer: await ask(place, enough.Token).ConfigureAwait(false))).ToList();
                while (asked.Count > 0)
                {
                    var one = await Task.WhenAny(asked).ConfigureAwait(false);
                    asked.Remove(one);
                    var (place, answer) = await one.ConfigureAwait(false);
                    if (answer == null) continue;
                    enough.Cancel();
                    if (own.Length == 0) last = place;
                    return (place, answer);
                }
            }
            return null;
        }
    }
}
