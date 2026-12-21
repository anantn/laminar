using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace Laminar;

/// Texts in the person's language. The English text is the key, so the code
/// says what it shows. A text that is missing or broken shows in English.
/// core/live/src/texts.rs is the same for
/// the stream's window, with the same files, which tools/texts.py writes.
/// tests/say tries it with texts/counting.json, as every app does.
public static partial class Say
{
    // The language's texts by key, with {} for each part. Null is English.
    static readonly Dictionary<string, JsonElement> texts = [];
    // Which form a number takes: a letter for each of 0 to 99, then for 100 to
    // 199, which stand for every larger number with the same last two digits.
    static string forms = "";

    /// Once, before the first page.
    public static void Set(string json)
    {
        texts.Clear();
        try
        {
            using var all = JsonDocument.Parse(json);
            forms = all.RootElement.GetProperty("forms").GetString() ?? "";
            if (forms.Length != 200) return;
            foreach (var t in all.RootElement.GetProperty("texts").EnumerateObject()) texts[t.Name] = t.Value.Clone();
        }
        catch (Exception e) when (e is JsonException or KeyNotFoundException or InvalidOperationException) { texts.Clear(); }
    }

    /// A text without parts: T("Pair again").
    public static string T(string text) =>
        texts.TryGetValue(text, out var t) && t.ValueKind == JsonValueKind.String ? t.GetString()! : text;

    /// One with parts: F($"Pair with {name}"). A part is a name or a number,
    /// never a piece of a sentence.
    public static string F(FormattableString text) => Fill(text, null) ?? text.ToString();

    /// For a number of things, with a whole sentence for 1 and for every other
    /// number, which is the key: N(n, $"1 device", $"{n} devices"). The number
    /// is the first part.
    public static string N(int n, FormattableString one, FormattableString many) =>
        Fill(many, n) ?? (n == 1 ? one : many).ToString();

    static string? Fill(FormattableString text, int? n)
    {
        if (texts.Count == 0) return null;
        if (!texts.TryGetValue(Part().Replace(text.Format, "{}"), out var t)) return null;
        var parts = Part().Matches(text.Format);
        // Whether a translation has all parts of the English. "One" may leave the
        // number out, but only where it is no other number, as 0 or 21.
        bool Whole(JsonElement words, bool one)
        {
            if (words.ValueKind != JsonValueKind.String) return false;
            var used = Part().Matches(words.GetString()!).Select(m => int.Parse(m.Groups[1].Value)).ToHashSet();
            return used.All(i => i < parts.Count) && Enumerable.Range(0, parts.Count).All(i => used.Contains(i) || (one && i == 0));
        }
        if (t.ValueKind == JsonValueKind.Object)
        {
            var onlyOne = forms.IndexOf('1') == 1 && forms.LastIndexOf('1') == 1;
            if (!t.TryGetProperty("other", out var other) || !t.EnumerateObject().All(f => Whole(f.Value, onlyOne && f.Name == "one"))) return null;
            var form = n is not { } count ? 'o' : forms[count < 100 ? Math.Max(count, 0) : 100 + count % 100];
            t = t.TryGetProperty(form switch { '1' => "one", 'f' => "few", 'm' => "many", _ => "other" }, out var found) ? found : other;
        }
        else if (!Whole(t, false)) return null;
        // Each part as the English has it, with its decimals.
        var values = parts.Select(p => string.Format(CultureInfo.CurrentCulture, p.Value, text.GetArguments())).ToArray();
        return Part().Replace(t.GetString()!, m => values[int.Parse(m.Groups[1].Value)]);
    }

    [GeneratedRegex(@"\{(\d{1,3})[^{}]*\}")]
    private static partial Regex Part();
}
