using Microsoft.UI.Xaml.Markup;

namespace Laminar;

/// A text in the person's language on a page: Text="{local:Tr Text='Pair again'}".
[MarkupExtensionReturnType(ReturnType = typeof(string))]
public sealed partial class TrExtension : MarkupExtension
{
    public string Text { get; set; } = "";
    protected override object ProvideValue() => Say.T(Text);
}
