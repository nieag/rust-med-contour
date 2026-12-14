import type { ClientWsMessage, ServerWsMessage } from "@medcontour/protocol";

export function httpUrlToWsUrl(baseUrl: string): string {
  const trimmed = baseUrl.trim().replace(/\/+$/, "");
  if (trimmed.startsWith("https://")) {
    return `wss://${trimmed.slice("https://".length)}/v1/ws`;
  }
  if (trimmed.startsWith("http://")) {
    return `ws://${trimmed.slice("http://".length)}/v1/ws`;
  }
  return `ws://${trimmed}/v1/ws`;
}

export interface CollabSocketHandlers {
  onOpen: () => void;
  onMessage: (msg: ServerWsMessage) => void;
  onClose: () => void;
  onError: (detail: string) => void;
}

export class CollabSocketClient {
  private ws: WebSocket | null = null;
  private readonly url: string;
  private readonly handlers: CollabSocketHandlers;

  constructor(baseUrl: string, handlers: CollabSocketHandlers) {
    this.url = httpUrlToWsUrl(baseUrl);
    this.handlers = handlers;
  }

  connect(): void {
    if (this.ws) return;
    const socket = new WebSocket(this.url);
    this.ws = socket;
    socket.onopen = () => {
      if (this.ws === socket) {
        this.handlers.onOpen();
      }
    };
    socket.onmessage = (event) => {
      if (this.ws !== socket || typeof event.data !== "string") return;
      try {
        const parsed = JSON.parse(event.data) as ServerWsMessage;
        this.handlers.onMessage(parsed);
      } catch (err) {
        this.handlers.onError(err instanceof Error ? err.message : String(err));
      }
    };
    socket.onerror = () => {
      if (this.ws === socket) {
        this.handlers.onError("WebSocket connection error");
      }
    };
    socket.onclose = () => {
      if (this.ws === socket) {
        this.ws = null;
        this.handlers.onClose();
      }
    };
  }

  send(msg: ClientWsMessage): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify(msg));
  }

  close(): void {
    const socket = this.ws;
    this.ws = null;
    if (socket) {
      socket.close();
    }
  }
}
