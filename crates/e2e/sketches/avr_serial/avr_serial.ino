// For crates/e2e/tests/arduino.rs: says hello, answers lines, counts its starts in the EEPROM.
#include <EEPROM.h>

void setup() {
  pinMode(LED_BUILTIN, OUTPUT);
  Serial.begin(115200);
  while (!Serial) {}
  byte starts = EEPROM.read(5) + 1;
  EEPROM.write(5, starts);
  Serial.print(F("hello from pin "));
  Serial.print(LED_BUILTIN);
  Serial.print(F(", start "));
  Serial.println(starts);
}

void loop() {
  static String line;
  digitalWrite(LED_BUILTIN, millis() / 100 % 2);
  while (Serial.available()) {
    char c = Serial.read();
    if (c != '\n') {
      line += c;
      continue;
    }
    Serial.print(F("got "));
    Serial.println(line);
    line = "";
  }
}
