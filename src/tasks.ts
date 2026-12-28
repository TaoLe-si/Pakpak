import type { TaskProgress } from "./types";

export interface TaskUiState {
  id: string;
  title: string;
  phase: string;
  last: TaskProgress | null;
  cancelling: boolean;
  hideTimer?: ReturnType<typeof setTimeout>;
}

export class TaskList {
  private tasks = new Map<string, TaskUiState>();
  private render: () => void;

  constructor(render: () => void) {
    this.render = render;
  }

  start(id: string, title: string, phase: string): void {
    clearTimeout(this.tasks.get(id)?.hideTimer);
    this.tasks.set(id, { id, title, phase, last: null, cancelling: false });
    this.render();
  }

  // A command may have several attempts. Only the caller knows whether a
  // password prompt, a session refresh or a final result follows an attempt.
  progress(p: TaskProgress): void {
    const task = this.tasks.get(p.taskId);
    if (!task || task.last?.done || p.done) return;
    task.last = p;
    this.render();
  }

  finish(id: string, success: boolean, message: string, outputPath = ""): void {
    const task = this.tasks.get(id);
    if (!task || task.last?.done) return;
    task.last = {
      taskId: id, phase: task.phase, done: true, success, message, outputPath,
      processed: task.last?.processed ?? 0, total: task.last?.total ?? 0,
      percent: success ? 100 : 0, currentFile: "", speedBps: 0,
    };
    task.hideTimer = setTimeout(() => {
      if (this.tasks.get(id) === task) this.dismiss(id);
    }, success || message === "操作已取消" ? 8000 : 15000);
    this.render();
  }

  dismiss(id: string): void {
    clearTimeout(this.tasks.get(id)?.hideTimer);
    this.tasks.delete(id);
    this.render();
  }

  async cancel(id: string, request: (id: string) => Promise<boolean>): Promise<void> {
    const task = this.tasks.get(id);
    if (!task || task.last?.done || task.cancelling) return;
    task.cancelling = true;
    this.render();
    let accepted = false;
    try {
      accepted = await request(id);
    } finally {
      if (!accepted && this.tasks.get(id) === task && !task.last?.done) {
        task.cancelling = false;
        this.render();
      }
    }
  }

  visible(): TaskUiState[] {
    const items = [...this.tasks.values()];
    const running = items.filter((t) => !t.last?.done);
    const finished = items.filter((t) => t.last?.done);
    return [...finished, ...running].slice(-4);
  }
}

export function statusTask(items: TaskUiState[]): TaskUiState | undefined {
  const running = items.filter((t) => !t.last?.done);
  return running.filter((t) => t.phase === "extract").at(-1) ?? running.at(-1);
}
