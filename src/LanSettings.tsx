import { useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import {
  applyLanAction, discardBlockedCopy, getLanStatus, inspectLanQueue, LAN_POLL_INTERVAL_MS,
  lanActionError, lanCollectionError, type BlockedCollection,
  normalizeLanAddress, sendLanCollection, type LanAction, type LanAddressAction, type LanPhase, type LanSnapshot,
} from "./lib/lan";
import "./styles/lan.css";

const phaseLabels: Record<LanPhase, string> = {
  unpaired: "未配对",
  connecting: "正在建立连接",
  listening: "等待另一台设备连接",
  verifying: "请核对两台设备的安全码",
  binding: "正在记录配对",
  connected: "已连接，正在同步",
  reconnecting: "连接中断，正在重连",
  paused: "同步已暂停",
  stopping: "正在停止同步",
  stopped: "同步已停止",
  error: "同步需要处理",
};

const connectionErrors: Record<string, string> = {
  config: "无法确认同步配置。若暂停或撤销未保存，重启后可能恢复同步。请先在另一台设备暂停或撤销，再核对本机配对记录。",
  settings: "无法核对应用排除设置，已保留待发队列并暂停发送。请修正设置后重启片羽。",
  binding: "配对记录未能完整保存。请撤销配对，然后在两台设备上重新配对。",
  storage: "历史存储或待发队列暂不可用。请检查双方的历史和集合容量。未确认的内容将留在队首重试。",
  address: "该地址当前不可用。请核对设备的私网地址。",
  listen: "无法开始监听。请检查本机地址和端口占用。",
  connect: "无法连接对方。请确认对方已开始监听，且两台设备在同一个私网。",
  identity: "未通过设备身份核验。请检查地址和两台设备显示的安全码。",
  timeout: "本次连接或安全码核对已超时。需要配对时，请从监听步骤重新开始。",
  protocol: "两台设备未能建立受保护的连接。请核对两台设备的程序版本。",
  disconnected: "与对方的连接已中断。已排队内容会等候重连。",
  shutdown: "停止同步超时。请核对当前状态后再操作。",
  thread: "同步服务暂不可用，请核对状态后重试。",
};

function activeDestination(connection: LanSnapshot["connection"]) {
  return connection.paired && connection.actions.includes("pause") &&
    ["connected", "reconnecting", "listening", "connecting"].includes(connection.phase);
}

const blockedReasons: Record<BlockedCollection["reason"], string> = {
  invalid: "队首的集合副本已损坏，无法发送。",
  too_large: "即使对方材料库为空，这份集合也超过容量上限。",
  peer_limit: "对方已确认，即使清理到空库，这份旧版副本也超过该设备的容量上限。",
};

function AddressEntry({ label, value, setValue, addresses }: {
  label: string;
  value: string;
  setValue: (value: string) => void;
  addresses?: string[];
}) {
  return <div className="lan-address-fields">
    {addresses && addresses.length > 0 && <label>选择本机私网地址
      <select value={addresses.includes(value) ? value : ""} onChange={event => setValue(event.currentTarget.value)}>
        <option value="">手动填写或选择地址</option>
        {[...new Set(addresses)].map(address => <option key={address} value={address}>{address}</option>)}
      </select>
    </label>}
    <label>{label}
      <input type="text" value={value} maxLength={22} autoComplete="off" spellCheck={false}
        placeholder="例如 192.168.1.12:45873" onChange={event => setValue(event.currentTarget.value)} />
    </label>
  </div>;
}

export function LanSettings({ closing }: { closing: boolean }) {
  const [expanded, setExpanded] = useState(false);
  const [visible, setVisible] = useState(() => document.visibilityState !== "hidden");
  const [status, setStatus] = useState<LanSnapshot | null>(null);
  const [readError, setReadError] = useState(false);
  const [failure, setFailure] = useState("");
  const [pending, setPending] = useState(false);
  const [listenAddress, setListenAddress] = useState("");
  const [connectAddress, setConnectAddress] = useState("");
  const [newAddress, setNewAddress] = useState("");
  const [revokeTicket, setRevokeTicket] = useState<string | null>(null);
  const [queueCheck, setQueueCheck] = useState<{ ticket: string; issue: BlockedCollection | null; note: string } | null>(null);
  const inspectButton = useRef<HTMLButtonElement>(null);
  const keepCopy = useRef<HTMLButtonElement>(null);
  const revokePrompt = !!revokeTicket && revokeTicket === status?.connection.ticket;
  const expandedRef = useRef(false);
  const visibleRef = useRef(visible);
  const mounted = useRef(false);
  const lifecycle = useRef(0);
  const operation = useRef(0);
  const mutating = useRef(false);
  const dismissRevoke = useRef<HTMLButtonElement>(null);
  const openRevoke = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    mounted.current = true;
    function onVisibility() {
      const nowVisible = document.visibilityState !== "hidden";
      if (nowVisible === visibleRef.current) return;
      visibleRef.current = nowVisible;
      lifecycle.current++;
      setVisible(nowVisible);
      setStatus(null);
      setRevokeTicket(null);
    }
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      mounted.current = false;
      lifecycle.current++;
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  useEffect(() => {
    if (!expanded || !visible || closing) return;
    const active = lifecycle.current;
    let running = true;
    let reading = false;
    setStatus(null);
    setReadError(false);

    async function read() {
      if (reading || mutating.current || active !== lifecycle.current) return;
      reading = true;
      const before = operation.current;
      const current = () => running && active === lifecycle.current && before === operation.current;
      try {
        const result = await getLanStatus();
        if (current()) {
          setStatus(result);
          setReadError(false);
        }
      } catch {
        if (current()) {
          setStatus(null);
          setRevokeTicket(null);
          setReadError(true);
        }
      } finally { reading = false; }
    }

    void read();
    const timer = window.setInterval(() => void read(), LAN_POLL_INTERVAL_MS);
    return () => {
      running = false;
      lifecycle.current++;
      window.clearInterval(timer);
    };
  }, [expanded, visible, closing]);

  useEffect(() => {
    if (revokePrompt) dismissRevoke.current?.focus();
  }, [revokePrompt]);

  const panel = expanded && visible && !closing ? status : null;
  const view = panel?.connection;
  const allowed = (type: LanAction["type"]) => !!view?.actions.includes(type);

  const canInspect = !!view?.paired && !!panel?.queue?.collections &&
    (activeDestination(view) || (view.phase === "paused" && allowed("resume")));
  const checked = queueCheck?.ticket === view?.ticket ? queueCheck : null;
  const issue = canInspect && !revokePrompt ? checked?.issue : null;
  useEffect(() => {
    if (issue) keepCopy.current?.focus();
  }, [issue]);
  useEffect(() => {
    if (!view || queueCheck?.ticket !== view.ticket || (queueCheck.issue && !canInspect)) setQueueCheck(null);
  }, [view, queueCheck, canInspect]);

  async function perform(request: LanAction | { type: "inspect" } | { type: "discard" }) {
    if (!view || mutating.current || !expandedRef.current || closing) return;
    if (request.type === "inspect" || request.type === "discard") {
      if (!canInspect || revokePrompt || (request.type === "discard" && !issue)) return;
    } else if (!allowed(request.type)) return;
    if (request.type === "revoke" && !revokePrompt) return;
    const active = lifecycle.current;
    operation.current++;
    mutating.current = true;
    setPending(true);
    setFailure("");
    setRevokeTicket(null);
    setQueueCheck(null);
    try {
      if (request.type === "inspect") {
        const found = await inspectLanQueue(view.ticket);
        if (active === lifecycle.current) setQueueCheck({
          ticket: view.ticket, issue: found,
          note: found ? "" : "未发现永久无法发送的集合。请核对双方剩余容量，队列会保留并重试。",
        });
        return;
      }
      if (request.type === "discard") {
        if (!issue) return;
        await discardBlockedCopy(view.ticket, issue);
        if (active === lifecycle.current) setQueueCheck({
          ticket: view.ticket, issue: null, note: "已移除这份待发副本。原集合和其余待发内容不受影响。",
        });
        return;
      }
      const result = await applyLanAction(request, view.ticket);
      if (active === lifecycle.current) {
        setStatus(result);
        setReadError(false);
        if (request.type === "relocate") setNewAddress("");
      }
    } catch (error) {
      if (active === lifecycle.current) {
        setStatus(null);
        setFailure(lanActionError(error));
      }
    } finally {
      mutating.current = false;
      if (mounted.current) setPending(false);
    }
  }

  function submitAddress(event: FormEvent<HTMLFormElement>, type: LanAddressAction, input: string) {
    event.preventDefault();
    if (pending || !allowed(type)) return;
    const address = normalizeLanAddress(input);
    if (!address) {
      setFailure("请输入私网 IPv4 地址，可带有效端口。例如 192.168.1.12:45873。");
      return;
    }
    void perform({ type, address });
  }

  return <details className="status-card lan-settings" onToggle={event => {
    if (event.target !== event.currentTarget || event.currentTarget.open === expandedRef.current) return;
    const open = event.currentTarget.open;
    expandedRef.current = open;
    lifecycle.current++;
    setExpanded(open);
    setQueueCheck(null);
    setStatus(null);
    setReadError(false);
    setFailure("");
    setRevokeTicket(null);
  }}>
    <summary>局域网同步</summary>
    {expanded && <div className="lan-panel" aria-busy={pending}>
      <p role="status">{closing ? "正在退出片羽" : pending ? "正在应用同步操作…" :
        view ? phaseLabels[view.phase] : readError ? "同步状态暂不可用" : "正在读取同步状态…"}</p>
      {readError && <p className="error" role="alert">无法读取同步状态。保持此处展开时会重新查询。</p>}
      {failure && <p className="error" role="alert">{failure}</p>}
      {view?.phase === "binding" && view.paired && <p className="notice">等待已配对的设备重新核验身份。原队列已保留，核验完成前不会加入新的同步内容。请在两台设备上打开片羽，必要时更改连接地址。</p>}
      {view?.error && !(view.error === "binding" && view.phase === "binding" && view.paired) && <p className="error" role="alert">{Object.hasOwn(connectionErrors, view.error)
        ? connectionErrors[view.error] : "同步连接暂不可用，请核对状态。"}</p>}
      {view?.role && view.address && <p className="lan-current-address">
        {view.role === "listen" ? "本机监听地址 " : "对端监听地址 "}<bdi>{view.address}</bdi>
      </p>}
      {(allowed("listen") || allowed("connect")) && <div className="lan-pair">
        <h3>配对两台设备</h3>
        <p>仅与自己信任的设备配对。双方确认后，新复制的合规文字、链接和 PNG 会自动发送，包括离线时排队的内容。请先设置需要排除的应用。</p>
        <p className="notice">两台设备需在同一私网。仅在其中一台开始监听，然后在另一台输入监听地址并连接。默认端口为 45873，片羽仅使用私网 IPv4，不会修改防火墙设置。</p>
        {allowed("listen") && <form onSubmit={event => submitAddress(event, "listen", listenAddress)}>
          <fieldset disabled={closing || pending}>
            <legend>在第一台设备上监听</legend>
            <AddressEntry label="本机监听地址" value={listenAddress} setValue={setListenAddress} addresses={panel?.localAddresses} />
            <button type="submit">开始监听</button>
          </fieldset>
        </form>}
        {allowed("connect") && <form onSubmit={event => submitAddress(event, "connect", connectAddress)}>
          <fieldset disabled={closing || pending}>
            <legend>在另一台设备上连接</legend>
            <AddressEntry label="对端监听地址" value={connectAddress} setValue={setConnectAddress} />
            <button type="submit">连接对方</button>
          </fieldset>
        </form>}
      </div>}
      {view?.phase === "listening" && !view.paired && <p className="notice">
        请在另一台设备输入上方监听地址。连接后，在两台设备上逐组核对安全码。
      </p>}
      {view?.phase === "verifying" && view.code && <section className="lan-verification" aria-label="配对安全码">
        <p>安全码由本次连接和双方设备密钥生成。请在两台设备逐组核对，完全相同时再分别确认。安全码不同时请取消配对。</p>
        <samp dir="ltr">{view.code}</samp>
        <p>{view.remainingSeconds ? "剩余约 " + view.remainingSeconds + " 秒" : "安全码已到期，请取消后重新配对。"}</p>
        {view.localConfirmed ? <p>{view.peerConfirmed ? "双方均已确认。" : "本机已确认，等待对方确认。"}</p> :
          <p>{view.peerConfirmed ? "对方已确认，请核对本机安全码。" : "双方都需要确认。"}</p>}
        {allowed("confirm") && <button type="button" disabled={pending || !view.remainingSeconds} onClick={() => {
          if (view.code && view.remainingSeconds && !view.localConfirmed) void perform({ type: "confirm", code: view.code });
        }}>安全码一致，确认此设备</button>}
      </section>}
      <div className="lan-actions">
        {allowed("cancel") && <button type="button" disabled={pending} onClick={() => void perform({ type: "cancel" })}>取消配对</button>}
        {allowed("pause") && <button type="button" disabled={pending} onClick={() => void perform({ type: "pause" })}>暂停同步</button>}
        {allowed("resume") && <button type="button" disabled={pending} onClick={() => void perform({ type: "resume" })}>恢复同步</button>}
      </div>
      {view?.paired && <p className="notice">合规的新文字、链接和 PNG 自动同步。PNG 只发送预览帧。暂停期间不收发，也不补发这段时间的历史。原待发内容会在恢复连接后继续发送。收件进入历史或新集合，不覆盖剪贴板。删除仅在本机生效。</p>}
      {view?.paired && (panel?.queue ? <dl className="lan-queue" aria-label="本机同步统计">
        <div><dt>待发历史</dt><dd>{panel.queue.clips}</dd></div>
        <div><dt>待发集合</dt><dd>{panel.queue.collections}</dd></div>
        <div><dt>已跳过</dt><dd>{panel.queue.skipped}</dd></div>
        <div><dt>已发送</dt><dd>{panel.queue.sent}</dd></div>
        <div><dt>已接收</dt><dd>{panel.queue.received}</dd></div>
      </dl> : <p className="notice">本机同步统计暂不可用。</p>)}
      {checked?.note && <p role="status" className="notice">{checked.note}</p>}
      {canInspect && <div className="lan-revoke">
        <button type="button" ref={inspectButton} disabled={pending || revokePrompt} aria-disabled={!!issue || pending || revokePrompt}
          onClick={() => { if (!issue) void perform({ type: "inspect" }); }}>检查待发队首</button>
        {issue && <div className="lan-confirmation" role="group" aria-label="处理无法发送的集合">
          <p>{blockedReasons[issue.reason]}</p>
          <p>只移除本机序号为 {issue.seq} 的待发副本。此操作无法撤回，原集合和其他待发内容会保留。</p>
          <div className="lan-actions">
            <button type="button" ref={keepCopy} disabled={pending} onClick={() => {
              setQueueCheck(null);
              inspectButton.current?.focus();
            }}>保留副本</button>
            <button type="button" disabled={pending} onClick={() => void perform({ type: "discard" })}>移除此待发副本</button>
          </div>
        </div>}
      </div>}
      {allowed("relocate") && <details className="lan-relocate">
        <summary>更改连接地址</summary>
        <form onSubmit={event => submitAddress(event, "relocate", newAddress)}>
          <fieldset disabled={pending || closing}>
            <legend>保留当前配对并更新地址</legend>
            <AddressEntry label={view?.role === "listen" ? "新的本机监听地址" : "新的对端地址"}
              value={newAddress} setValue={setNewAddress} addresses={view?.role === "listen" ? panel?.localAddresses : undefined} />
            <button type="submit">应用新地址</button>
          </fieldset>
        </form>
      </details>}
      {allowed("revoke") && <div className="lan-revoke">
        <button type="button" ref={openRevoke} disabled={pending || !!issue} aria-expanded={revokePrompt}
          onClick={() => setRevokeTicket(view?.ticket ?? null)}>{view?.paired ? "撤销配对" : "重置本机配对记录"}</button>
        {revokePrompt && <div className="lan-confirmation" role="group" aria-label="确认撤销配对">
          <p>撤销会清除本机配对记录和待发数据。已送达的副本仍留在对方设备。本机和对方设备需要分别撤销。</p>
          <div className="lan-actions">
            <button type="button" ref={dismissRevoke} disabled={pending} onClick={() => {
              setRevokeTicket(null);
              openRevoke.current?.focus();
            }}>保留配对</button>
            <button type="button" disabled={pending} onClick={() => void perform({ type: "revoke" })}>确认撤销配对</button>
          </div>
        </div>}
      </div>}
    </div>}
  </details>;
}

export function SendCollection({ revision, collectionId, collectionName, disabled }: {
  revision: string;
  collectionId: string;
  collectionName: string;
  disabled: boolean;
}) {
  const [destination, setDestination] = useState<LanSnapshot["connection"] | null>(null);
  const confirming = destination !== null;
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ text: string; failed: boolean } | null>(null);
  const live = useRef(false);
  const context = useRef(0);
  const sending = useRef(false);
  const promptId = useId();
  const startButton = useRef<HTMLButtonElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);
  useLayoutEffect(() => {
    setDestination(null);
    setMessage(null);
    return () => { context.current++; };
  }, [revision, collectionId, collectionName, disabled]);
  useEffect(() => {
    if (confirming) cancelButton.current?.focus();
  }, [confirming]);

  async function prepare() {
    if (disabled || sending.current) return;
    const active = context.current;
    sending.current = true;
    setPending(true);
    setDestination(null);
    setMessage(null);
    try {
      const { connection, queue } = await getLanStatus();
      if (!live.current || active !== context.current) return;
      if (!queue || !activeDestination(connection)) {
        throw { code: "permission_unknown" };
      }
      setDestination(connection);
    } catch (error) {
      if (live.current && active === context.current) setMessage({
        text: (error as { code?: unknown })?.code === "permission_unknown"
          ? "请先在主窗口设置中配对设备并启用同步。"
          : "无法确认接收设备，请先核对局域网同步状态。",
        failed: true,
      });
    } finally {
      sending.current = false;
      if (live.current) setPending(false);
    }
  }

  async function send() {
    if (disabled || sending.current || !destination) return;
    const active = context.current;
    sending.current = true;
    setDestination(null);
    setPending(true);
    setMessage(null);
    try {
      await sendLanCollection(revision, collectionId, destination.ticket);
      if (live.current && active === context.current) setMessage({ text: "集合已加入发送队列。", failed: false });
    } catch (error) {
      if (live.current && active === context.current) setMessage({ text: lanCollectionError(error), failed: true });
    } finally {
      sending.current = false;
      if (live.current) setPending(false);
    }
  }

  return <div className="lan-send" aria-busy={pending}>
    <button type="button" ref={startButton} disabled={disabled || pending} aria-expanded={confirming}
      aria-controls={confirming ? promptId : undefined} onClick={() => void prepare()}>
      局域网发送集合
    </button>
    {confirming && !disabled && <div id={promptId} className="lan-confirmation" role="group" aria-label="确认发送集合">
      <p>发送「{collectionName}」的当前副本给已配对设备。{destination.role === "listen" ? "本机监听地址" : "对方地址"} <bdi>{destination.address}</bdi>。</p>
      <p>PNG 只发送预览帧。离线时会排队，后续修改或删除本机集合不会撤回该副本。</p>
      <div className="lan-actions">
        <button type="button" ref={cancelButton} onClick={() => {
          setDestination(null);
          startButton.current?.focus();
        }}>取消发送</button>
        <button type="button" disabled={pending} onClick={() => void send()}>确认加入发送队列</button>
      </div>
    </div>}
    {pending && <p role="status">正在加入发送队列…</p>}
    {message && <p role={message.failed ? "alert" : "status"} className={message.failed ? "error" : "notice"}>{message.text}</p>}
  </div>;
}
