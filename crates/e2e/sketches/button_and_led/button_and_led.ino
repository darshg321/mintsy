// The LED of a board with an ESP32-C3 follows its boot button, and every change is said at the USB port.
// For Olimex ESP32-C3-DevKit-Lipo: LED at GPIO8, lit by a low level, button at GPIO9.
#include <Preferences.h>

Preferences kept;
int before = -1;

void setup() {
  Serial.begin(115200);
  pinMode(8, OUTPUT);
  pinMode(9, INPUT_PULLUP);
  kept.begin("starts");
  kept.putUInt("count", kept.getUInt("count") + 1);
}

void loop() {
  int up = digitalRead(9);
  digitalWrite(8, up);
  if (up != before) Serial.printf("%s, start %u of %s, %u MHz\n", up ? "released" : "pressed", kept.getUInt("count"), ESP.getChipModel(), getCpuFrequencyMhz());
  before = up;
  delay(10);
}
