/**
 * 任务对话的场景标题：TaskChatScene 拉到任务事实后写进来，Toolbar 用它显示任务名字；
 * 切走任务对话（组件卸载或换任务）就清掉，别的场景不带着上一份标题。
 * titles 另留一份按任务 id 的标题：顶栏「← 来处」写任务名时，任务页已经切走、当前标题清掉了。
 */
import { create } from 'zustand';

interface TaskChromeState {
  taskTitle: string | null;
  titles: Record<string, string>;
  setTaskTitle: (title: string | null) => void;
  rememberTitle: (taskId: string, title: string) => void;
}

export const useTaskChromeStore = create<TaskChromeState>()((set) => ({
  taskTitle: null,
  titles: {},
  setTaskTitle: (taskTitle) => set({ taskTitle }),
  rememberTitle: (taskId, title) =>
    set((state) =>
      state.titles[taskId] === title
        ? state
        : { titles: { ...state.titles, [taskId]: title } },
    ),
}));
