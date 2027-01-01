#nullable enable
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;

namespace SkipMark
{
    /// <summary>
    /// Counts the videos of a scan and guesses how long the rest takes. What makes the difference, measured on fifty episodes and ten movies:
    /// whether the engine remembers the answer (no time at all), whether an episode is the first new one of its folder (the engine
    /// listens to its neighbours too, and that takes long on a hard disk), whether it is a movie, and 4K.
    /// </summary>
    internal sealed class ScanClock
    {
        /// <summary>The time of a new video next to an ordinary one: an episode, the first one of its folder on an SSD, the same on a slower disk, a movie, and these four in 4K.</summary>
        private static readonly double[] Usual = { 1, 2, 7, 2.5, 4.5, 5.5, 10.5, 4.5 };

        private static readonly int Remembered = Usual.Length;

        private sealed class Video
        {
            public string? Folder;
            public bool Sharp;
            public int Near;                // how long the engine listens to its neighbours: 0 = it has heard them, 1 = a little, 2 = long
            public bool Gone;
            public bool? New;               // null: nobody has asked the engine yet
            public int Place;               // 1 = finished first, 0 = not finished
            public double? Took;            // seconds; null: it failed or was held up, which says nothing about the others

            /// <summary>What takes longer was held up: an answer from memory by a disk that was asleep, for example, and any other one by a computer that was.</summary>
            public double Most => New == false ? 1 : 2 * 60 * 60;
        }

        private readonly Video[] videos;
        private readonly Stopwatch watch = new Stopwatch();
        private Video? now;
        private string? power;
        private int done;
        private bool blind;

        /// <summary>The videos in the order of the scan. A movie has no folder: the engine does not compare it with its neighbours.</summary>
        public ScanClock(IEnumerable<(string? Folder, bool Sharp)> all) =>
            videos = all.Select(v => new Video { Folder = v.Folder, Sharp = v.Sharp }).ToArray();

        /// <summary>The engine cannot say what it remembers, so there will be no time.</summary>
        public void GiveUp()
        {
            lock (videos) blind = true;
        }

        public void Learn(int n, bool isNew, int near = 0)
        {
            lock (videos)
            {
                var v = videos[n];
                (v.New, v.Near) = (isNew, near);
                if (v.Took > v.Most) v.Took = null;     // the engine was asked too late: it remembers what it has just found
            }
        }

        /// <summary>The server passes this one over, for example because its file is missing.</summary>
        public void Drop(int n)
        {
            lock (videos) videos[n].Gone = true;
        }

        /// <summary>power: how much of the computer the engine gets from now on.</summary>
        public void Begin(int n, string power)
        {
            lock (videos)
            {
                if (power != this.power) Forget();
                this.power = power;
                now = videos[n];
                if (now.Gone) (now.Gone, now.New) = (false, true);      // its file is there again, and the engine is not asked about it twice
                watch.Restart();
            }
        }

        /// <summary>With more or less power everything takes another time than before.</summary>
        private void Forget()
        {
            foreach (var v in videos) v.Took = null;
        }

        /// <summary>The video is finished. Without an answer it still counts, but its time does not.</summary>
        public void End(bool answered)
        {
            lock (videos)
            {
                if (now == null) return;
                if (now.Place == 0) now.Place = ++done;
                var took = watch.Elapsed.TotalSeconds;
                now.Took = answered && took < now.Most ? took : (double?)null;
                now = null;
            }
        }

        /// <summary>Left: seconds, or null as long as nobody can say. Blind: nobody ever will.</summary>
        public (int Done, int All, double? Left, bool Blind) Look()
        {
            lock (videos) return (done, videos.Count(v => !v.Gone), blind ? null : Left(), blind);
        }

        private double? Left()
        {
            var took = new double[Usual.Length + 1];
            int[] count = new int[took.Length], rest = new int[took.Length];
            var current = -1;
            var opened = new HashSet<string?>(videos.Where(v => v.New == false).Select(v => v.Folder));
            foreach (var v in videos.Where(v => !v.Gone).OrderBy(v => v.Place == 0 ? int.MaxValue : v.Place))
            {
                if (v.New == null) return null;
                var kind = v.New == false ? Remembered : (v.Sharp ? 4 : 0) + (v.Folder == null ? 3 : opened.Add(v.Folder) ? v.Near : 0);
                if (v == now) current = kind;
                else if (v.Place == 0) rest[kind]++;
                else if (v.Took != null)
                {
                    took[kind] += v.Took.Value;
                    count[kind]++;
                }
            }

            // The finished ones say how long an ordinary video takes on this computer, and more and more about their own kind.
            var ordinary = took.Take(Remembered).Sum() / Usual.Select((usual, kind) => usual * count[kind]).Sum();
            double Guess(int kind) => kind == Remembered
                ? took[kind] / Math.Max(1, count[kind])
                : (2 * Usual[kind] * ordinary + took[kind]) / (2 + count[kind]);
            var left = current < 0 ? 0 : Math.Max(0, Guess(current) - watch.Elapsed.TotalSeconds);
            for (var kind = 0; kind < rest.Length; kind++)
                if (rest[kind] > 0) left += rest[kind] * Guess(kind);
            return double.IsNaN(left) ? (double?)null : left;        // a new one is left and none is finished yet
        }
    }
}
