(function () {
  var actions = [
    { label: "H", title: "제목", line: "## " },
    { label: "B", title: "굵게", wrap: ["**", "**", "굵은 글씨"], style: "font-weight:800" },
    { label: "I", title: "기울임", wrap: ["*", "*", "기울임"], style: "font-style:italic" },
    { label: "S", title: "취소선", wrap: ["~~", "~~", "취소선"], style: "text-decoration:line-through" },
    { label: "코드", title: "인라인 코드", wrap: ["`", "`", "code"] },
    { label: "{ }", title: "코드 블록", wrap: ["```\n", "\n```", "code"] },
    { label: "링크", title: "링크", link: true },
    { label: "• 목록", title: "글머리 목록", line: "- " },
    { label: "1. 목록", title: "번호 목록", line: "1. " },
    { label: "❝", title: "인용", line: "> " },
    { label: "표", title: "표", insert: "\n| 제목 | 제목 |\n| --- | --- |\n| 내용 | 내용 |\n" },
    { label: "―", title: "구분선", insert: "\n---\n" }
  ];

  function apply(area, action) {
    var start = area.selectionStart, end = area.selectionEnd, value = area.value;
    var selected = value.slice(start, end);
    var before = value.slice(0, start), after = value.slice(end);
    var text, from, to;

    if (action.wrap) {
      var inner = selected || action.wrap[2];
      text = action.wrap[0] + inner + action.wrap[1];
      from = start + action.wrap[0].length;
      to = from + inner.length;
    } else if (action.link) {
      var label = selected || "링크 텍스트";
      text = "[" + label + "](https://)";
      from = start + label.length + 3;
      to = from + 8;
    } else if (action.line) {
      var lineStart = before.lastIndexOf("\n") + 1;
      var block = value.slice(lineStart, end).split("\n").map(function (line, i) {
        return (action.line === "1. " ? i + 1 + ". " : action.line) + line;
      }).join("\n");
      area.value = value.slice(0, lineStart) + block + after;
      area.focus();
      area.setSelectionRange(lineStart, lineStart + block.length);
      return;
    } else {
      text = action.insert;
      from = to = start + text.length;
    }

    area.value = before + text + after;
    area.focus();
    area.setSelectionRange(from, to);
  }

  function init() {
    document.querySelectorAll(".board-form textarea").forEach(function (area) {
      var bar = document.createElement("div");
      bar.className = "md-toolbar";
      bar.setAttribute("role", "toolbar");
      bar.setAttribute("aria-label", "마크다운 서식");
      actions.forEach(function (action) {
        var button = document.createElement("button");
        button.type = "button";
        button.className = "md-button";
        button.textContent = action.label;
        button.title = action.title;
        button.setAttribute("aria-label", action.title);
        if (action.style) button.style.cssText = action.style;
        button.addEventListener("click", function () { apply(area, action); });
        bar.appendChild(button);
      });
      area.parentNode.insertBefore(bar, area);
    });
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else init();
})();
