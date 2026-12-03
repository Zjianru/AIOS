/** 打开 Office 浮层的那一份文件：附件 id（sha256:）或本机路径，二选一。 */
export interface OfficeFileRef {
  /** 附件 id（sha256:...）或路径。 */
  id: string;
  name: string;
  bytes: number;
  mime?: string | null;
  /** 交付记录/结果卡的相对路径属于哪个任务（服务按它到 library/office 找）。 */
  taskId?: string;
}
