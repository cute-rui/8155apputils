import { Scroll, Text, View, mount, platform, signal } from "nsh";
import { Button, Input, NavPage, NavStack, createNavStack } from "nsh/base";
import { Window } from "nsh/desktop";
import { Assistant } from "app-native";

const assistant = new Assistant();
const metrics = signal("");
const box = signal(assistant.inbox());
const keyword = signal("");
const hits = signal("");
const favText = signal(assistant.favorites());
const entryNote = signal("");
const inboxNote = signal("");

type Route = { name: "home" } | { name: "status" } | { name: "transfer" } | { name: "entry" };

const nav = createNavStack<Route>([{ name: "home" }]);

const known = /^(memory|storage|net|ip|thermal|cpu|zone)=/;

function adopt(previous: string, incoming: string): string {
  const lines = incoming.split("\n").filter((line) => line.length > 0);
  for (const line of lines) {
    if (!known.test(line)) {
      const error = `error=${line.replace(/[\r\n]/g, " ")}`;
      return previous ? `${previous}\n${error}` : error;
    }
  }
  return lines.join("\n");
}

function divide1000(raw: string): string {
  const value = Number(raw);
  if (!Number.isFinite(value)) return raw;
  const sign = value < 0 ? "-" : "";
  const abs = Math.abs(value);
  const whole = Math.floor(abs / 1000);
  const frac = abs % 1000;
  if (frac === 0) return `${sign}${whole}`;
  const digits = String(frac).padStart(3, "0").replace(/0+$/, "");
  return `${sign}${whole}.${digits}`;
}

function oneDecimal(raw: string, unit: number): string {
  const value = Number(raw);
  if (!Number.isFinite(value)) return raw;
  const tenths = Math.round((value / unit) * 10);
  const sign = tenths < 0 ? "-" : "";
  const abs = Math.abs(tenths);
  return `${sign}${Math.floor(abs / 10)}.${abs % 10}`;
}

function describe(line: string): string {
  if (line.includes("error:")) return line;
  if (line.startsWith("memory=")) {
    const parts = line.slice("memory=".length).split("/");
    if (parts.length !== 3) return line;
    const avail = Math.floor(Number(parts[0]) / 1024);
    const total = Math.floor(Number(parts[1]) / 1024);
    if (!Number.isFinite(avail) || !Number.isFinite(total)) return line;
    const low = parts[2] === "1" ? " 低内存" : "";
    return `内存 可用 ${avail} MiB / 共 ${total} MiB${low}`;
  }
  if (line.startsWith("storage=")) {
    const parts = line.slice("storage=".length).split("/");
    if (parts.length !== 2) return line;
    return `存储 可用 ${oneDecimal(parts[0], 1024 * 1024 * 1024)} GiB / 共 ${oneDecimal(parts[1], 1024 * 1024 * 1024)} GiB`;
  }
  if (line.startsWith("net=")) {
    const parts = line.slice("net=".length).split("/");
    if (parts.length !== 2) return line;
    return `网速 下行 ${oneDecimal(parts[0], 1024)} KB/s 上行 ${oneDecimal(parts[1], 1024)} KB/s`;
  }
  if (line.startsWith("ip=")) return `IP ${line.slice(3)}`;
  if (line === "thermal=unavailable") return "温控 不可用";
  if (line.startsWith("thermal=")) {
    const words = ["正常", "轻度", "中度", "严重", "临界", "紧急", "关机"];
    const level = Number(line.slice("thermal=".length));
    if (Number.isInteger(level) && level >= 0 && level <= 6) return `温控 ${words[level]}`;
    return line;
  }
  if (line === "cpu=unread") return "CPU 读不到";
  if (line.startsWith("cpu=")) {
    const body = line.slice(4);
    const cut = body.indexOf(":");
    if (cut < 0) return line;
    const freqs = body.slice(cut + 1).split("/");
    if (freqs.length !== 2) return line;
    return `CPU${body.slice(0, cut)} ${divide1000(freqs[0])}/${divide1000(freqs[1])} MHz`;
  }
  if (line === "zone=unread") return "温度 读不到";
  if (line.startsWith("zone=")) {
    const body = line.slice(5);
    const cut = body.lastIndexOf(":");
    if (cut <= 0) return line;
    return `${body.slice(0, cut)} ${divide1000(body.slice(cut + 1))} °C`;
  }
  return line;
}

function Page(props: { title: string; children: any }) {
  const desktop = platform.os !== "android" && platform.os !== "ios";
  return (
    <NavPage title={props.title}>
      <View
        style={{
          flex: 1,
          backgroundColor: "#0f172a",
          paddingTop: "env(safe-area-inset-top)",
          paddingRight: "env(safe-area-inset-right)",
          paddingBottom: "env(safe-area-inset-bottom)",
          paddingLeft: "env(safe-area-inset-left)",
        }}
      >
        <Scroll style={{ flex: 1 }}>
          <View style={{ padding: 16, gap: 12 }}>
            {desktop && nav.routes().length > 1 ? (
              <Row label="返回" fill={false} onPress={() => nav.pop()} />
            ) : null}
            {props.children}
          </View>
        </Scroll>
      </View>
    </NavPage>
  );
}

function Row(props: { label: string; onPress: () => void; fill?: boolean }) {
  const fill = props.fill !== false;
  return (
    <Button
      onPress={props.onPress}
      style={{
        minHeight: 48,
        borderRadius: 12,
        justifyContent: "center",
        paddingLeft: 16,
        paddingRight: 16,
        backgroundColor: fill ? "#1d4ed8" : "#334155",
      }}
    >
      <Text style={{ fontSize: 18, color: "#ffffff" }}>{props.label}</Text>
    </Button>
  );
}

function Home() {
  return (
    <Page title="车机助手">
      <Text style={{ fontSize: 28, color: "#f8fafc" }}>车机助手</Text>
      <Row label="状态" onPress={() => nav.push({ name: "status" })} />
      <Row label="传包" onPress={() => nav.push({ name: "transfer" })} />
      <Row label="入口" onPress={() => nav.push({ name: "entry" })} />
    </Page>
  );
}

function Status() {
  const lines = () => (metrics() ? metrics().split("\n").filter((line) => line.length > 0) : []);
  return (
    <Page title="状态">
      <Row
        label="刷新"
        onPress={() => metrics.set(adopt(metrics(), assistant.refresh()))}
      />
      {lines().length === 0 ? <Text style={{ fontSize: 18, color: "#e2e8f0" }}>点刷新读取当前状态</Text> : null}
      <Each of={lines()}>
        {(line) => <Text style={{ fontSize: 18, color: "#f8fafc" }}>{describe(line())}</Text>}
      </Each>
    </Page>
  );
}

function parseInbox(text: string) {
  let state = "idle";
  let reason = "";
  let url = "";
  const apks: { name: string; bytes: string }[] = [];
  for (const line of text.split("\n")) {
    if (line.startsWith("state=")) state = line.slice(6);
    else if (line.startsWith("reason=")) reason = line.slice(7);
    else if (line.startsWith("url=")) url = line.slice(4);
    else if (line.startsWith("apk=")) {
      const rest = line.slice(4);
      const tab = rest.indexOf("\t");
      if (tab >= 0) apks.push({ name: rest.slice(0, tab), bytes: rest.slice(tab + 1) });
    }
  }
  return { state, reason, url, apks };
}

function Transfer() {
  const view = () => parseInbox(box());
  return (
    <Page title="传包">
      <Row
        label="开始接收"
        onPress={() => {
          box.set(assistant.start_inbox());
          inboxNote.set("");
        }}
      />
      <Row
        label="停止接收"
        fill={false}
        onPress={() => {
          box.set(assistant.stop_inbox());
          inboxNote.set("");
        }}
      />
      <Row label="刷新列表" fill={false} onPress={() => box.set(assistant.inbox())} />
      {view().state === "up" ? <Text style={{ fontSize: 18, color: "#e2e8f0" }}>正在接收</Text> : null}
      {view().state === "idle" ? <Text style={{ fontSize: 18, color: "#e2e8f0" }}>还没有开始接收</Text> : null}
      {view().state === "down" ? (
        <Text style={{ fontSize: 18, color: "#fecaca" }}>{`接收失败 ${view().reason}`}</Text>
      ) : null}
      {view().state === "up" && view().url === "none" ? (
        <Text style={{ fontSize: 22, color: "#f8fafc" }}>已经监听 8721，但没有局域网地址</Text>
      ) : null}
      {view().url.startsWith("http") ? (
        <Text style={{ fontSize: 28, color: "#f8fafc" }}>{view().url}</Text>
      ) : null}
      {view().apks.length === 0 ? <Text style={{ fontSize: 18, color: "#e2e8f0" }}>还没有收到安装包</Text> : null}
      <Each of={view().apks}>
        {(apk) => (
          <View style={{ gap: 8 }}>
            <Text style={{ fontSize: 18, color: "#f8fafc" }}>{`${apk().name}  ${apk().bytes} 字节`}</Text>
            <Row
              label="用浏览器打开"
              onPress={() => inboxNote.set(assistant.open_in_browser(apk().name))}
            />
          </View>
        )}
      </Each>
      {inboxNote() ? <Text style={{ fontSize: 18, color: "#f8fafc" }}>{inboxNote()}</Text> : null}
    </Page>
  );
}

function rows(text: string, prefix: string) {
  const out: { pkg: string; cls: string; label: string }[] = [];
  for (const line of text.split("\n")) {
    if (!line.startsWith(prefix)) continue;
    const parts = line.slice(prefix.length).split("\t");
    if (parts.length < 3) continue;
    out.push({ pkg: parts[0], cls: parts[1], label: parts.slice(2).join(" ") });
  }
  return out;
}

function Entry() {
  const hitRows = () => (keyword() ? rows(hits(), "hit=") : []);
  const favRows = () => rows(favText(), "fav=");
  return (
    <Page title="入口">
      <Row label="悬浮窗授权" onPress={() => entryNote.set(assistant.open_setting("overlay"))} />
      <Row label="无障碍设置" onPress={() => entryNote.set(assistant.open_setting("accessibility"))} />
      <Row label="开发者选项" onPress={() => entryNote.set(assistant.open_setting("developer"))} />
      <Row label="应用详情" onPress={() => entryNote.set(assistant.open_setting("apps"))} />
      <Input
        value={keyword()}
        placeholder="搜索包名、类名或标题"
        onChange={({ value }) => {
          keyword.set(value);
          const found = assistant.search(value);
          hits.set(found);
          if (found.startsWith("error:")) entryNote.set(found);
        }}
        style={{ minHeight: 48, fontSize: 18, color: "#f8fafc" }}
      />
      {hits().startsWith("error:") && keyword() ? (
        <Text style={{ fontSize: 18, color: "#fecaca" }}>{hits()}</Text>
      ) : null}
      <Each of={hitRows()}>
        {(hit) => (
          <View style={{ gap: 8 }}>
            <Text style={{ fontSize: 18, color: "#f8fafc" }}>{hit().label}</Text>
            <Text style={{ fontSize: 14, color: "#94a3b8" }}>{`${hit().pkg}/${hit().cls}`}</Text>
            <Row label="打开" onPress={() => entryNote.set(assistant.launch(`${hit().pkg}/${hit().cls}`))} />
            <Row
              label="收藏"
              fill={false}
              onPress={() => {
                entryNote.set(assistant.favorite(`${hit().pkg}/${hit().cls}`));
                favText.set(assistant.favorites());
              }}
            />
          </View>
        )}
      </Each>
      <Text style={{ fontSize: 20, color: "#f8fafc" }}>收藏</Text>
      {favRows().length === 0 ? <Text style={{ fontSize: 18, color: "#e2e8f0" }}>还没有收藏</Text> : null}
      <Each of={favRows()}>
        {(hit) => (
          <View style={{ gap: 8 }}>
            <Text style={{ fontSize: 18, color: "#f8fafc" }}>{hit().label}</Text>
            <Text style={{ fontSize: 14, color: "#94a3b8" }}>{`${hit().pkg}/${hit().cls}`}</Text>
            <Row label="打开" onPress={() => entryNote.set(assistant.launch(`${hit().pkg}/${hit().cls}`))} />
            <Row
              label="收藏"
              fill={false}
              onPress={() => {
                entryNote.set(assistant.favorite(`${hit().pkg}/${hit().cls}`));
                favText.set(assistant.favorites());
              }}
            />
          </View>
        )}
      </Each>
      {entryNote() ? <Text style={{ fontSize: 18, color: "#f8fafc" }}>{entryNote()}</Text> : null}
    </Page>
  );
}

function App() {
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => {
        if (route.name === "home") return <Home />;
        if (route.name === "status") return <Status />;
        if (route.name === "transfer") return <Transfer />;
        return <Entry />;
      }}
    </NavStack>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
