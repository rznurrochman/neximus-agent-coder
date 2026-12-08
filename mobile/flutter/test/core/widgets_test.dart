// The shared building blocks of lib/core/widgets.dart and responsive.dart, on a phone and a tablet: AsyncView's
// loading → content / error → Retry / empty, NxPage's actions folding into ⋮, ListDetail's two panes vs a pushed
// page, AdaptiveGrid's columns, StatusChip's colours, LoadingView's "slow link" line, the Downloads sheet.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/responsive.dart';
import 'package:neximus/core/theme.dart';
import 'package:neximus/core/transfers.dart';
import 'package:neximus/core/widgets.dart';

import '../support/harness.dart';

const phone = Size(411, 891);
const tablet = Size(1280, 800);

void main() {
  setUpAll(mockPlatform);

  group('AsyncView', () {
    testWidgets('a spinner with the menu\'s name, then the content', (tester) async {
      final c = Completer<String>();
      await tester.pumpWidget(appFrame(AsyncView<String>(load: () => c.future, builder: (_, d, _) => ListView(children: [Text('got $d')])), menuName: 'Docker'));
      expect(find.byType(LoadingView), findsOneWidget);
      expect(find.text('Loading Docker…'), findsOneWidget);
      expect(find.text('The server is taking a while (a slow link?)'), findsOneWidget);
      c.complete('data');
      await tester.pump();
      expect(find.byType(LoadingView), findsNothing);
      expect(find.text('got data'), findsOneWidget);
    });

    testWidgets('after 6 s the "slow link" line shows', (tester) async {
      await tester.pumpWidget(appFrame(AsyncView<String>(load: () => Completer<String>().future, builder: (_, d, _) => Text(d))));
      double opacity() => tester.widget<AnimatedOpacity>(find.ancestor(of: find.textContaining('taking a while'), matching: find.byType(AnimatedOpacity))).opacity;
      expect(opacity(), 0);
      await tester.pump(const Duration(seconds: 7));
      expect(opacity(), 1);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('an error with Retry; Retry loads again', (tester) async {
      var calls = 0;
      await tester.pumpWidget(appFrame(AsyncView<String>(
        load: () async {
          calls++;
          if (calls == 1) throw ApiError('The server answered 500', status: 500);
          return 'ok';
        },
        builder: (_, d, _) => ListView(children: [Text('content $d')]),
      )));
      await tester.pump();
      expect(find.byType(ErrorView), findsOneWidget);
      expect(find.text('The server answered 500'), findsOneWidget);
      expect(find.byIcon(Icons.error_outline), findsOneWidget);
      await tester.tap(find.text('Retry'));
      await tester.pump();
      expect(calls, 2);
      expect(find.text('content ok'), findsOneWidget);
    });

    testWidgets('offline errors show the cloud icon', (tester) async {
      await tester.pumpWidget(appFrame(ErrorView(error: ApiError('Cannot reach the server'))));
      expect(find.byIcon(Icons.cloud_off), findsOneWidget);
      expect(find.text('Retry'), findsNothing, reason: 'no Retry without onRetry');
    });

    testWidgets('isEmpty → the empty state', (tester) async {
      await tester.pumpWidget(appFrame(AsyncView<List<int>>(
        load: () async => [],
        isEmpty: (d) => d.isEmpty,
        empty: const EmptyState(icon: Icons.inbox, title: 'Nothing here', message: 'Add one'),
        builder: (_, d, _) => const Text('list'),
      )));
      await tester.pump();
      expect(find.text('Nothing here'), findsOneWidget);
      expect(find.text('Add one'), findsOneWidget);
      expect(find.text('list'), findsNothing);
    });

    testWidgets('poll loads again only while shown (TickerMode) and in the foreground', (tester) async {
      var calls = 0;
      var ticking = true;
      late StateSetter set;
      await tester.pumpWidget(appFrame(StatefulBuilder(builder: (context, s) {
        set = s;
        return TickerMode(
          enabled: ticking,
          child: AsyncView<int>(poll: const Duration(seconds: 5), load: () async => ++calls, builder: (_, d, _) => ListView(children: [Text('n$d')])),
        );
      })));
      await tester.pump();
      expect(calls, 1);
      await tester.pump(const Duration(seconds: 5));
      expect(calls, 2);
      set(() => ticking = false);
      await tester.pump();
      await tester.pump(const Duration(seconds: 11));
      expect(calls, 2, reason: 'a hidden menu does not poll');
      set(() => ticking = true);
      await tester.pump();
      AppState.instance.foreground = false;
      await tester.pump(const Duration(seconds: 5));
      expect(calls, 2, reason: 'no polling in the background');
      AppState.instance.foreground = true;
      await tester.pump(const Duration(seconds: 5));
      expect(calls, 3);
      await tester.pumpWidget(const SizedBox());
    });
  });

  group('NxPage', () {
    List<PageAction> actions(int n) => [for (var i = 0; i < n; i++) PageAction(Icons.star, 'Action $i', () {}, primary: i == n - 1)];

    testWidgets('on a phone the actions beyond the room fold into ⋮ (the primary one stays)', (tester) async {
      setScreen(tester, phone);
      await tester.pumpWidget(appFrame(NxPage(title: 'Docker', actions: actions(6), body: const SizedBox())));
      // (411 - 200) / 52 = 4 places: 3 icons + ⋮
      expect(find.byType(PopupMenuButton<int>), findsOneWidget);
      expect(find.byTooltip('Action 5'), findsOneWidget, reason: 'the primary action is kept visible');
      await tester.tap(find.byType(PopupMenuButton<int>));
      await tester.pumpAndSettle();
      expect(find.text('Action 4'), findsOneWidget);
    });

    testWidgets('on a tablet all of them are icons', (tester) async {
      setScreen(tester, tablet);
      await tester.pumpWidget(appFrame(NxPage(title: 'Docker', actions: actions(6), body: const SizedBox())));
      expect(find.byType(PopupMenuButton<int>), findsNothing);
      for (var i = 0; i < 6; i++) {
        expect(find.byTooltip('Action $i'), findsOneWidget);
      }
    });

    testWidgets('tabs scroll on a phone; a fab keeps room under the list', (tester) async {
      setScreen(tester, phone);
      await tester.pumpWidget(appFrame(NxPage(
        title: 'T',
        tabs: const [Tab(text: 'One'), Tab(text: 'Two')],
        fab: FloatingActionButton(onPressed: () {}, child: const Icon(Icons.add)),
        body: Builder(builder: (context) => TabBarView(children: [Text('pad ${MediaQuery.paddingOf(context).bottom}'), const Text('two')])),
      )));
      expect(tester.widget<TabBar>(find.byType(TabBar)).isScrollable, isTrue);
      expect(find.text('pad 76.0'), findsOneWidget);
    });
  });

  group('ListDetail', () {
    Widget page() => Scaffold(
          body: ListDetail<String>(
            selected: null,
            detailTitle: (i) => 'Detail of $i',
            list: (context, open) => ListView(children: [for (final i in ['a', 'b']) ListTile(title: Text('item $i'), onTap: () => open(i))]),
            detail: (context, i) => Text('detail $i'),
          ),
        );

    testWidgets('a phone pushes the detail as a page', (tester) async {
      setScreen(tester, phone);
      await tester.pumpWidget(appFrame(page()));
      expect(find.text('Select an item'), findsNothing);
      await tester.tap(find.text('item b'));
      await tester.pumpAndSettle();
      expect(find.text('detail b'), findsOneWidget);
      expect(find.text('Detail of b'), findsOneWidget);
      expect(find.text('item a'), findsNothing);
    });

    testWidgets('a tablet shows both panes', (tester) async {
      setScreen(tester, tablet);
      await tester.pumpWidget(appFrame(page()));
      expect(find.text('Select an item'), findsOneWidget);
      await tester.tap(find.text('item a'));
      await tester.pump();
      expect(find.text('detail a'), findsOneWidget);
      expect(find.text('item b'), findsOneWidget);
    });
  });

  group('responsive', () {
    testWidgets('AdaptiveGrid: one column on a phone, several on a tablet', (tester) async {
      Future<double> width(Size s) async {
        setScreen(tester, s);
        await tester.pumpWidget(appFrame(Scaffold(body: SingleChildScrollView(child: AdaptiveGrid(children: [for (var i = 0; i < 4; i++) Text('c$i')])))));
        return tester.getSize(find.ancestor(of: find.text('c0'), matching: find.byType(SizedBox)).first).width;
      }

      expect(await width(phone), 411 - 2 * 12, reason: 'one column, the page padding of a phone (12)');
      // tablet 1280: padding 28 → 1224 wide, 340 min → 3 columns
      expect(await width(tablet), closeTo((1224 - 2 * 10) / 3, 0.01));
    });

    testWidgets('pagePadding: 12 / 20 / 28', (tester) async {
      final seen = <double>[];
      for (final w in [400.0, 800.0, 1200.0]) {
        setScreen(tester, Size(w, 800));
        await tester.pumpWidget(appFrame(Builder(builder: (c) {
          seen.add(pagePadding(c));
          return const SizedBox();
        })));
      }
      expect(seen, [12, 20, 28]);
    });

    testWidgets('StatusChip colours from state words', (tester) async {
      late BuildContext ctx;
      await tester.pumpWidget(appFrame(Builder(builder: (c) {
        ctx = c;
        return const StatusChip('running');
      })));
      final nx = Nx.of(ctx);
      expect(StatusChip.colorFor(ctx, 'Running'), nx.good);
      expect(StatusChip.colorFor(ctx, 'healthy'), nx.good);
      expect(StatusChip.colorFor(ctx, 'Exited (1)'), nx.bad);
      expect(StatusChip.colorFor(ctx, 'failed'), nx.bad);
      expect(StatusChip.colorFor(ctx, 'paused'), nx.warn);
      expect(StatusChip.colorFor(ctx, 'pending'), nx.warn);
      expect(StatusChip.colorFor(ctx, 'unknown'), nx.muted);
    });

    testWidgets('KV stacks under 360 dp, one line above', (tester) async {
      Future<bool> stacked(double w) async {
        await tester.pumpWidget(appFrame(Center(child: SizedBox(width: w, child: const KV('Label', 'Value')))));
        return tester.getTopLeft(find.text('Value')).dy > tester.getTopLeft(find.text('Label')).dy;
      }

      expect(await stacked(300), isTrue);
      expect(await stacked(500), isFalse);
    });
  });

  group('Downloads sheet', () {
    testWidgets('the button shows once there is a download; the sheet lists it, failed, with a retry', (tester) async {
      setScreen(tester, phone);
      final tr = Transfers.instance;
      for (final t in [...tr.items]) {
        tr.remove(t);
      }
      await tester.pumpWidget(appFrame(Scaffold(appBar: AppBar(actions: const [TransfersButton()]), body: const SizedBox())));
      expect(find.byType(IconButton), findsNothing);
      final api = AppState.instance.api;
      AppState.instance.api = null;
      tr.start('report.zip', const TransferRequest('/api/x'));
      AppState.instance.api = api;
      await tester.pump();
      // (the wording of the sheet changes often: found by type and icon)
      await tester.tap(find.descendant(of: find.byType(TransfersButton), matching: find.byType(IconButton)));
      await tester.pumpAndSettle();
      expect(find.text('report.zip'), findsOneWidget);
      expect(find.text('Not paired with a server'), findsOneWidget);
      expect(find.byIcon(Icons.refresh), findsOneWidget, reason: 'a failed one can be started again');
      await tester.tap(find.text('Clear finished'));
      await tester.pumpAndSettle();
      expect(find.byType(EmptyState), findsOneWidget);
      expect(tr.items, isEmpty);
    });
  });
}
