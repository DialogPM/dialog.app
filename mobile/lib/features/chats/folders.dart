// Chat folders (state/chat_folders.dart; port of the desktop's features/chats/folders.tsx): the
// editor, "Add to folder" from a chat's menu and the list in Settings → Chats.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/chat_folders.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/emoji_picker.dart';
import '../../widgets/ui.dart';

/// Saves the list; false when the core refused it (the error is shown).
Future<bool> _save(List<ChatFolder> folders) async {
  final ok = await attempt(() async {
    await saveChatFolders(folders);
    return true;
  });
  return ok == true;
}

/// Leaves a tab that no longer exists.
void _leaveFolder(String id) {
  if (appData.chatFilter == 'folder:$id') store.set((d) => d.copyWith(chatFilter: 'all'));
}

/// Opens the editor of a folder (a new one when none is given; [include] starts its chats).
Future<void> openFolderEditor(BuildContext context, {ChatFolder? folder, List<String> include = const []}) async {
  final cur = chatFolders.value;
  if (folder == null && cur.folders.length >= cur.max) {
    await showConfirm(context, title: context.t('folders.title'), body: context.t('folders.limit', args: {'count': cur.max}), confirmLabel: context.t('common.ok'), danger: false);
    return;
  }
  await Navigator.of(context).push(MaterialPageRoute<void>(
    builder: (_) => FolderEditorPage(initial: folder ?? ChatFolder(id: newFolderId(), include: include), isNew: folder == null),
  ));
}

class FolderEditorPage extends ConsumerStatefulWidget {
  const FolderEditorPage({super.key, required this.initial, required this.isNew});
  final ChatFolder initial;
  final bool isNew;

  @override
  ConsumerState<FolderEditorPage> createState() => _FolderEditorPageState();
}

class _FolderEditorPageState extends ConsumerState<FolderEditorPage> {
  late ChatFolder _f = widget.initial;
  late final _name = TextEditingController(text: widget.initial.name);
  bool _busy = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  bool get _hasName => _name.text.trim().isNotEmpty || _f.preset != null;
  bool get _valid => _hasName && (_f.direct || _f.groups || _f.include.isNotEmpty);

  Future<void> _submit() async {
    if (!_valid || _busy) return;
    setState(() => _busy = true);
    final f = _f.copyWith(name: _name.text.trim());
    final cur = chatFolders.value.folders;
    final ok = await _save(widget.isNew ? [...cur, f] : [for (final x in cur) x.id == f.id ? f : x]);
    if (!mounted) return;
    setState(() => _busy = false);
    if (ok) Navigator.of(context).pop();
  }

  Future<void> _delete() async {
    final ok = await _save(chatFolders.value.folders.where((x) => x.id != _f.id).toList());
    if (!ok || !mounted) return;
    _leaveFolder(_f.id);
    Navigator.of(context).pop();
  }

  Future<void> _emoji() async {
    final e = await pickEmoji(context);
    if (e != null && mounted) setState(() => _f = _f.copyWith(emoji: e));
  }

  Future<void> _pick(bool include) async {
    final refs = await Navigator.of(context).push<List<String>>(MaterialPageRoute(
      builder: (_) => ChatPickerPage(title: context.t(include ? 'folders.includeTitle' : 'folders.excludeTitle'), selected: include ? _f.include : _f.exclude),
    ));
    if (refs == null || !mounted) return;
    setState(() {
      _f = include
          ? _f.copyWith(include: refs, exclude: _f.exclude.where((r) => !refs.contains(r)).toList())
          : _f.copyWith(exclude: refs, include: _f.include.where((r) => !refs.contains(r)).toList());
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final conversations = ref.watch(storeProvider.select((s) => s.conversations));
    final byRef = <String, Conversation>{
      for (final c in conversations.values)
        if (chatRef(c) != null) chatRef(c)!: c,
    };

    Widget chats(bool include) {
      final list = include ? _f.include : _f.exclude;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Padding(
          padding: const EdgeInsets.only(left: 4, bottom: 8, top: 16),
          child: Eyebrow(context.t(include ? 'folders.included' : 'folders.excluded')),
        ),
        ListCard(children: [
          for (final r in list)
            ListRow(
              iconWidget: Avatar(name: byRef[r]?.title ?? '?', path: byRef[r]?.avatarPath, seed: byRef[r]?.id ?? r, size: 30, group: r.startsWith('group:')),
              title: byRef[r]?.title ?? context.t('folders.unknownChat'),
              trailing: IconBtn(
                'x',
                size: 34,
                iconSize: 15,
                tooltip: context.t('folders.removeChat'),
                onPressed: () => setState(() {
                  _f = include ? _f.copyWith(include: list.where((x) => x != r).toList()) : _f.copyWith(exclude: list.where((x) => x != r).toList());
                }),
              ),
            ),
          ListRow(icon: 'plus', title: context.t(include ? 'folders.addChats' : 'folders.excludeChats'), onTap: () => _pick(include)),
        ]),
      ]);
    }

    return PaneScaffold(
      header: PaneHeader(title: context.t(widget.isNew ? 'folders.new' : 'folders.edit')),
      body: ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
        Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
          Tap(
            onTap: _emoji,
            onLongPress: _f.emoji == null ? null : () => setState(() => _f = _f.copyWith(clearEmoji: true)),
            color: t.sunk,
            radius: BorderRadius.circular(12),
            semanticLabel: context.t('folders.emoji'),
            child: SizedBox(
              width: 50,
              height: 50,
              child: Center(child: _f.emoji != null ? Text(_f.emoji!, style: const TextStyle(fontSize: 24)) : AppIcon('folder', size: 22, color: t.muted)),
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: AppField(
              controller: _name,
              label: context.t('folders.name'),
              hint: _f.preset != null ? context.t('folders.preset.${_f.preset}') : context.t('folders.namePlaceholder'),
              maxLength: kMaxFolderName,
              autofocus: widget.isNew,
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => _submit(),
            ),
          ),
        ]),
        if (_f.emoji != null)
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: LinkBtn(label: context.t('folders.noEmoji'), fontSize: 13, onPressed: () => setState(() => _f = _f.copyWith(clearEmoji: true))),
          ),
        Padding(padding: const EdgeInsets.only(left: 4, bottom: 8, top: 16), child: Eyebrow(context.t('folders.rules'))),
        ListCard(children: [
          ToggleRow(icon: 'user', label: context.t('folders.ruleDirect'), on: _f.direct, onToggle: () => setState(() => _f = _f.copyWith(direct: !_f.direct))),
          ToggleRow(icon: 'users', label: context.t('folders.ruleGroups'), on: _f.groups, onToggle: () => setState(() => _f = _f.copyWith(groups: !_f.groups))),
          ToggleRow(
            icon: 'chat',
            label: context.t('folders.ruleUnread'),
            sub: context.t('folders.ruleUnreadHint'),
            on: _f.unreadOnly,
            onToggle: () => setState(() => _f = _f.copyWith(unreadOnly: !_f.unreadOnly)),
          ),
          ToggleRow(icon: 'mute', label: context.t('folders.ruleMuted'), on: _f.muted, onToggle: () => setState(() => _f = _f.copyWith(muted: !_f.muted))),
        ]),
        chats(true),
        chats(false),
        if (!_valid) ...[
          const SizedBox(height: 12),
          Text(context.t(_hasName ? 'folders.needChats' : 'folders.needName'), style: ts(13, color: t.muted)),
        ],
        const SizedBox(height: 18),
        Btn(label: context.t('common.save'), busy: _busy, height: 46, onPressed: _valid ? _submit : null),
        if (!widget.isNew) ...[
          const SizedBox(height: 10),
          Btn(label: context.t('folders.delete'), icon: 'trash', kind: BtnKind.danger, height: 46, onPressed: _busy ? null : _delete),
        ],
      ]),
    );
  }
}

/// Picks chats (archived ones too) for a folder's list; pops with the refs.
class ChatPickerPage extends ConsumerStatefulWidget {
  const ChatPickerPage({super.key, required this.title, required this.selected});
  final String title;
  final List<String> selected;

  @override
  ConsumerState<ChatPickerPage> createState() => _ChatPickerPageState();
}

class _ChatPickerPageState extends ConsumerState<ChatPickerPage> {
  late final _picked = [...widget.selected];
  final _search = TextEditingController();

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final q = _search.text.trim().toLowerCase();
    final conversations = ref.watch(storeProvider.select((s) => s.conversations));
    final list = conversations.values.where((c) => !c.callLink && chatRef(c) != null && (q.isEmpty || c.title.toLowerCase().contains(q))).toList()
      ..sort((a, b) => b.sortTime.compareTo(a.sortTime));
    return PaneScaffold(
      header: PaneHeader(
        title: widget.title,
        actions: [LinkBtn(label: context.t('common.ok'), onPressed: () => Navigator.of(context).pop(_picked))],
      ),
      body: Column(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
          child: AppField(controller: _search, hint: context.t('chats.search'), sunk: true, onChanged: (_) => setState(() {})),
        ),
        Expanded(
          child: list.isEmpty
              ? Padding(padding: const EdgeInsets.all(24), child: Text(context.t('folders.noChats'), style: ts(14, color: t.muted)))
              : ListView.builder(
                  itemCount: list.length,
                  itemBuilder: (context, i) {
                    final c = list[i];
                    final r = chatRef(c)!;
                    final on = _picked.contains(r);
                    return Tap(
                      onTap: () => setState(() => on ? _picked.remove(r) : _picked.add(r)),
                      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
                      child: Row(children: [
                        CheckBox(on: on),
                        const SizedBox(width: 12),
                        Avatar(name: c.title, path: c.avatarPath, seed: c.id, size: 36, group: c.isGroup),
                        const SizedBox(width: 12),
                        Expanded(child: Text(c.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 550, color: t.ink))),
                      ]),
                    );
                  },
                ),
        ),
      ]),
    );
  }
}

/// "Add to folder" from a chat's menu: the folders, each ticked when the chat is in it.
Future<void> showAddToFolder(BuildContext context, Conversation conv) async {
  final chat = chatRef(conv);
  if (chat == null) return;
  await showModalBottomSheet<void>(
    context: context,
    useSafeArea: true,
    isScrollControlled: true,
    builder: (ctx) => _AddToFolderSheet(conv: conv, chat: chat, parent: context),
  );
}

class _AddToFolderSheet extends StatefulWidget {
  const _AddToFolderSheet({required this.conv, required this.chat, required this.parent});
  final Conversation conv;
  final String chat;

  /// Where the sheet was opened from (the editor opens there once the sheet is closed).
  final BuildContext parent;

  @override
  State<_AddToFolderSheet> createState() => _AddToFolderSheetState();
}

class _AddToFolderSheetState extends State<_AddToFolderSheet> {
  bool _busy = false;

  Future<void> _toggle(List<ChatFolder> folders, ChatFolder f) async {
    if (_busy) return;
    setState(() => _busy = true);
    await _save(withChat(folders, f.id, widget.chat, !isFolderMember(f, widget.conv)));
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return SafeArea(
      top: false,
      child: ValueListenableBuilder<ChatFolders>(
        valueListenable: chatFolders,
        builder: (context, state, _) => SingleChildScrollView(
          child: Padding(
            padding: const EdgeInsets.only(top: 14, bottom: 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
                child: Text(context.t('folders.addTo'), style: ts(13, weight: 600, color: t.muted)),
              ),
              if (widget.conv.archived)
                Padding(
                  padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
                  child: Text(context.t('folders.archivedHint'), style: ts(12.5, color: t.muted)),
                ),
              for (final f in state.folders)
                Tap(
                  onTap: () => _toggle(state.folders, f),
                  padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 14),
                  child: Row(children: [
                    // Whether the chat belongs to the folder, not whether it shows there now (an
                    // archived, read or muted chat may not): the tick must be there to take it out.
                    CheckBox(on: isFolderMember(f, widget.conv)),
                    const SizedBox(width: 14),
                    Expanded(child: Text('${f.emoji != null ? '${f.emoji} ' : ''}${folderName(f, context.t)}', style: ts(15.5, weight: 550, color: t.ink))),
                  ]),
                ),
              if (state.folders.length < state.max)
                Tap(
                  onTap: () {
                    Navigator.of(context).pop();
                    if (widget.parent.mounted) unawaited(openFolderEditor(widget.parent, include: [widget.chat]));
                  },
                  padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 14),
                  child: Row(children: [
                    AppIcon('folderplus', size: 19, color: t.muted),
                    const SizedBox(width: 16),
                    Expanded(child: Text(context.t('folders.new'), style: ts(15.5, weight: 550, color: t.ink))),
                  ]),
                ),
            ]),
          ),
        ),
      ),
    );
  }
}

/// Settings → Chats → Folders: the list (order, edit, remove) and the suggested folders.
class FoldersCard extends StatelessWidget {
  const FoldersCard({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<ChatFolders>(
      valueListenable: chatFolders,
      builder: (context, state, _) {
        final folders = state.folders;
        final full = folders.length >= state.max;
        final suggested = missingPresets(folders);
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('folders.title'))),
          ListCard(children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
              child: Text(context.t('folders.hint', args: {'count': state.max}), style: ts(13, color: t.muted, height: 1.45)),
            ),
            for (var i = 0; i < folders.length; i++)
              ListRow(
                iconWidget: SizedBox(
                  width: 22,
                  child: Center(child: folders[i].emoji != null ? Text(folders[i].emoji!, style: const TextStyle(fontSize: 18)) : AppIcon('folder', size: 19, color: t.muted)),
                ),
                title: folderName(folders[i], context.t),
                onTap: () => openFolderEditor(context, folder: folders[i]),
                trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                  IconBtn('arrowup', size: 34, iconSize: 16, tooltip: context.t('folders.moveUp'), onPressed: i == 0 ? null : () => _save(moveFolder(folders, folders[i].id, -1))),
                  IconBtn(
                    'arrowdown',
                    size: 34,
                    iconSize: 16,
                    tooltip: context.t('folders.moveDown'),
                    onPressed: i == folders.length - 1 ? null : () => _save(moveFolder(folders, folders[i].id, 1)),
                  ),
                  IconBtn('trash', size: 34, iconSize: 16, tooltip: context.t('folders.delete'), onPressed: () async {
                    final id = folders[i].id;
                    if (await _save(folders.where((x) => x.id != id).toList())) _leaveFolder(id);
                  }),
                ]),
              ),
            ListRow(
              icon: 'folderplus',
              title: context.t('folders.new'),
              sub: full ? context.t('folders.limit', args: {'count': state.max}) : null,
              onTap: full ? null : () => openFolderEditor(context),
            ),
          ]),
          if (suggested.isNotEmpty && !full) ...[
            Padding(padding: const EdgeInsets.only(left: 4, bottom: 8, top: 16), child: Eyebrow(context.t('folders.suggested'))),
            ListCard(children: [
              for (final p in suggested)
                ListRow(
                  icon: 'folder',
                  title: context.t('folders.preset.$p'),
                  sub: context.t('folders.presetHint.$p'),
                  trailing: Btn(label: context.t('common.add'), kind: BtnKind.secondary, height: 34, expand: false, onPressed: () => _save([...folders, presetFolder(p)])),
                ),
            ]),
          ],
        ]);
      },
    );
  }
}
