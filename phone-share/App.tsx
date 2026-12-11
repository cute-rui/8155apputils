import { mount, signal, Text, View, Picker } from "nsh";
import { Window } from "nsh/desktop";
import { Shelf } from "app-native";

const shelf = new Shelf();

type OfferLine = { id: number; name: string; bytes: number };
type Summary = { state: string; reason: string; urls: string[]; files: OfferLine[]; errors: string[] };

function parseSummary(text: string): Summary {
  let state = "idle";
  let reason = "";
  const urls: string[] = [];
  const files: OfferLine[] = [];
  const errors: string[] = [];
  for (const line of text.split("\n")) {
    if (line.startsWith("state=")) state = line.slice("state=".length);
    else if (line.startsWith("reason=")) reason = line.slice("reason=".length);
    else if (line.startsWith("error=")) errors.push(line.slice("error=".length));
    else if (line.startsWith("url=")) urls.push(line.slice("url=".length));
    else if (line.startsWith("file=")) {
      const rest = line.slice("file=".length);
      const first = rest.indexOf("\t");
      const last = rest.lastIndexOf("\t");
      if (first >= 0 && last > first) {
        const id = Number(rest.slice(0, first));
        const name = rest.slice(first + 1, last);
        const bytes = Number(rest.slice(last + 1));
        if (Number.isFinite(id) && Number.isFinite(bytes)) files.push({ id, name, bytes });
      }
    }
  }
  return { state, reason, urls, files, errors };
}

function App() {
  const summaryText = signal(shelf.summary());
  const warnings = signal<string[]>([]);
  const view = () => parseSummary(summaryText());

  const pick = async () => {
    const items = await Picker.pickFiles({ multiple: true });
    if (items.length === 0) return;
    const notes: string[] = [];
    let text = summaryText();
    for (const item of items) {
      if (item.file === null) notes.push(`太大，没读进来 ${item.name}`);
      else text = shelf.stage(item.name, new Uint8Array(await item.file.arrayBuffer()));
    }
    warnings.set(notes);
    summaryText.set(text);
  };

  const share = () => {
    const next = view().state === "up" ? shelf.stop() : shelf.start();
    summaryText.set(next);
  };

  return (
    <View
      class="flex-1 bg-background"
      style={{
        paddingTop: "env(safe-area-inset-top)",
        paddingRight: "env(safe-area-inset-right)",
        paddingBottom: "env(safe-area-inset-bottom)",
        paddingLeft: "env(safe-area-inset-left)",
      }}
    >
      <View class="flex-1 gap-4 p-5">
        <Text class="text-foreground" style={{ fontSize: 28 }}>传文件</Text>
        <View role="button" onPress={() => pick()} class="bg-primary rounded-xl px-5 py-4" style={{ minHeight: 56, justifyContent: "center" }}>
          <Text class="text-primary-foreground" style={{ fontSize: 20 }}>选择要传的文件</Text>
        </View>
        <View role="button" onPress={share} class="bg-primary rounded-xl px-5 py-4" style={{ minHeight: 56, justifyContent: "center" }}>
          <Text class="text-primary-foreground" style={{ fontSize: 20 }}>{view().state === "up" ? "停止共享" : "开始共享"}</Text>
        </View>
        {warnings().map((note) => (
          <Text class="text-foreground" style={{ fontSize: 18 }}>{note}</Text>
        ))}
        {view().state === "down" ? <Text class="text-foreground" style={{ fontSize: 18 }}>{view().reason}</Text> : null}
        {view().errors.map((error) => (
          <Text class="text-foreground" style={{ fontSize: 18 }}>{error}</Text>
        ))}
        {view().urls.map((url) => (
          <Text class="text-foreground" style={{ fontSize: 26 }}>{url === "none" ? "已经监听 8080，但没有局域网地址" : url}</Text>
        ))}
        {view().files.length === 0 ? (
          <Text class="text-foreground" style={{ fontSize: 18 }}>还没有选择文件</Text>
        ) : (
          view().files.map((file) => (
            <View class="flex-row items-center gap-3" style={{ minHeight: 56 }}>
              <View class="flex-1 gap-1">
                <Text class="text-foreground" style={{ fontSize: 20 }}>{file.name}</Text>
                <Text class="text-foreground" style={{ fontSize: 16 }}>{`${file.bytes} 字节`}</Text>
              </View>
              <View
                role="button"
                onPress={() => summaryText.set(shelf.remove(file.id))}
                class="bg-secondary rounded-xl px-5 py-4"
                style={{ minHeight: 56, justifyContent: "center" }}
              >
                <Text class="text-secondary-foreground" style={{ fontSize: 20 }}>移除</Text>
              </View>
            </View>
          ))
        )}
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
