// Adds Copy to commands. The pages read the same without this file.
for (const pre of document.querySelectorAll('.doc pre')) {
  const box = document.createElement('div'), b = document.createElement('button');
  box.className = 'copy'; b.type = 'button'; b.textContent = 'Copy';
  pre.replaceWith(box); box.append(pre, b);
  b.onclick = async () => {
    try { await navigator.clipboard.writeText(pre.textContent.trim()); b.textContent = 'Copied'; }
    catch { getSelection().selectAllChildren(pre); b.textContent = 'Selected'; }
    setTimeout(() => b.textContent = 'Copy', 1600);
  };
}
