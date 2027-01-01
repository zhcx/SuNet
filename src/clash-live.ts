// Clash 纯函数工具：连接实时速率差分
// 零运行时外部依赖（仅类型导出），可直接用 node --experimental-strip-types --test 单测

export interface RatePair {
  upRate: number;
  downRate: number;
}

export interface ConnectionRatesSample {
  hasRates: boolean;
  totalUpRate: number;
  totalDownRate: number;
  byId: Map<string, RatePair>;
  byHost: Map<string, RatePair>;
  byProc: Map<string, RatePair>;
}

interface PrevBytes {
  up: number;
  down: number;
  at: number;
}

/** 根据相邻两次 /connections 快照按连接 ID 差分计算实时速率（B/s），自动清理已关闭连接 */
export class ConnectionRateTracker {
  private prevById = new Map<string, PrevBytes>();
  private prevTotal: { up: number; down: number; at: number } | null = null;

  reset(): void {
    this.prevById.clear();
    this.prevTotal = null;
  }

  sample(
    snap: {
      upload_total: number;
      download_total: number;
      connections: readonly { id: string; host: string; process: string; upload: number; download: number }[];
    },
    nowMs: number,
  ): ConnectionRatesSample {
    const out: ConnectionRatesSample = {
      hasRates: false,
      totalUpRate: 0,
      totalDownRate: 0,
      byId: new Map(),
      byHost: new Map(),
      byProc: new Map(),
    };
    const nextById = new Map<string, PrevBytes>();
    const hostAgg = new Map<string, RatePair>();
    const procAgg = new Map<string, RatePair>();

    for (const c of snap.connections) {
      nextById.set(c.id, { up: c.upload, down: c.download, at: nowMs });
      const prev = this.prevById.get(c.id);
      let upRate = 0;
      let downRate = 0;
      if (prev) {
        const dtSec = Math.max(0.1, (nowMs - prev.at) / 1000);
        upRate = Math.max(0, (c.upload - prev.up) / dtSec);
        downRate = Math.max(0, (c.download - prev.down) / dtSec);
        if (nowMs > prev.at) out.hasRates = true;
      }
      out.byId.set(c.id, { upRate, downRate });

      const hk = c.host || "（未知目标）";
      const ha = hostAgg.get(hk) ?? { upRate: 0, downRate: 0 };
      ha.upRate += upRate;
      ha.downRate += downRate;
      hostAgg.set(hk, { upRate: ha.upRate, downRate: ha.downRate });

      const pk = c.process || "（未知进程）";
      const pa = procAgg.get(pk) ?? { upRate: 0, downRate: 0 };
      pa.upRate += upRate;
      pa.downRate += downRate;
      procAgg.set(pk, { upRate: pa.upRate, downRate: pa.downRate });
    }
    this.prevById = nextById;

    if (this.prevTotal && nowMs > this.prevTotal.at) {
      const dtSec = (nowMs - this.prevTotal.at) / 1000;
      out.totalUpRate = Math.max(0, (snap.upload_total - this.prevTotal.up) / dtSec);
      out.totalDownRate = Math.max(0, (snap.download_total - this.prevTotal.down) / dtSec);
    }
    this.prevTotal = { up: snap.upload_total, down: snap.download_total, at: nowMs };
    return out;
  }
}
