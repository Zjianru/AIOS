/// 记忆条目的来源平话（D159）：页面只显示人能读懂的一句，不露 sourceKind 代号。
///
/// - 用户说的：`你说的`
/// - 网页/URL：`读来的 · 出处`
/// - file:/tool:：`读来的 · 文件名/工具`
/// - 其余：`Kind 记的，可错`
export function memorySourceLabel(sourceKind: string, sourceRef: string): string {
  const kind = sourceKind.trim();
  const ref = sourceRef.trim();
  if (kind === 'user') return '你说的';
  if (kind === 'web' || /^https?:\/\//i.test(ref)) {
    return ref ? `读来的 · ${ref}` : '读来的 · 网页';
  }
  if (ref.startsWith('file:')) {
    const path = ref.slice('file:'.length).trim();
    return path ? `读来的 · ${path}` : '读来的 · 文件';
  }
  if (ref.startsWith('tool:')) {
    const tool = ref.slice('tool:'.length).trim();
    return tool ? `读来的 · ${tool}` : '读来的 · 工具';
  }
  if (kind === 'file') {
    return ref ? `读来的 · ${ref}` : '读来的 · 文件';
  }
  if (kind === 'tool') {
    return ref ? `读来的 · ${ref}` : '读来的 · 工具';
  }
  return 'Kind 记的，可错';
}
