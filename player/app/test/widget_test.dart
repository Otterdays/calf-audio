import 'package:flutter_test/flutter_test.dart';
import 'package:calf_player/main.dart';

void main() {
  testWidgets('CALF Player renders title and transport controls', (WidgetTester tester) async {
    await tester.pumpWidget(const CalfPlayerApp());
    expect(find.text('CALF Player'), findsOneWidget);
    expect(find.text('Browse'), findsOneWidget);
    expect(find.text('Scan'), findsOneWidget);
    expect(find.text('Convert'), findsOneWidget);
    expect(find.text('+ MP3'), findsOneWidget);
  });
}
