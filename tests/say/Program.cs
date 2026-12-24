// The Windows app's reading of a language's file, with the cases that every app
// is tested with (texts/counting.json).
using System.Text.Json;
using Laminar;

Console.OutputEncoding = System.Text.Encoding.UTF8;
var wrong = 0;
void Check(string got, string expected, string why)
{
    if (got == expected) return;
    wrong++;
    Console.WriteLine($"{why}: \"{got}\" instead of \"{expected}\"");
}
foreach (var one in JsonDocument.Parse(File.ReadAllText(args[0])).RootElement.EnumerateArray())
{
    Say.Set(one.GetRawText());
    foreach (var said in one.GetProperty("said").EnumerateArray())
    {
        var (n, who) = (said[0].GetInt32(), "Sam");
        Check(Say.N(n, $"1 file for {who}", $"{n} files for {who}"), said[1].GetString()!, one.GetProperty("why").GetString()!);
    }
}
Say.Set($$$"""{"forms": "{{{new string('o', 200)}}}", "texts": {"Connect": "Verbinden", "Bad": 5, "{} took {} ms": "{1} ms: {0}", "Lost {}": "Weg", "Odd {}": "{0} {7}"}}""");
Check(Say.T("Connect"), "Verbinden", "a text");
Check(Say.T("Bad") + Say.T("Not there"), "BadNot there", "a text that isn't one");
Check(Say.F($"{"studio"} took {12} ms"), "12 ms: studio", "parts that change places");
Check(Say.F($"Lost {"a"}") + Say.F($"Odd {"b"}"), "Lost aOdd b", "a text whose parts are wrong");
foreach (var broken in new[] { "", "[]", "{}", "{\"forms\": 5}" })
{
    Say.Set(broken);
    Check(Say.T("Connect"), "Connect", "a file that can't be read");
}
Console.WriteLine(wrong == 0 ? "ok" : $"{wrong} wrong");
return wrong == 0 ? 0 : 1;
