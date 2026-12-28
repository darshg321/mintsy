// Ultisense: writes a file to the card in its socket and reads it again.
#include <SD.h>
#include <SPI.h>

const int CS = 10, MOSI_PIN = 11, SCK_PIN = 12, MISO_PIN = 13;

void setup() {
  Serial.begin(115200);
  SPI.begin(SCK_PIN, MISO_PIN, MOSI_PIN, CS);
}

void loop() {
  if (!SD.begin(CS, SPI, 20000000)) {
    Serial.println("no card");
    delay(500);
    return;
  }
  Serial.printf("card type %d, %llu MB\n", SD.cardType(), SD.cardSize() / (1024 * 1024));
  File folder = SD.open("/");
  while (File file = folder.openNextFile()) Serial.printf("  %s %u\n", file.name(), file.size());
  File log = SD.open("/log.txt", FILE_WRITE);
  for (int i = 0; i < 1000; i++) log.printf("line %d\n", i);
  log.close();
  File back = SD.open("/log.txt");
  int lines = 0;
  bool same = true;
  while (back.available()) same &= back.readStringUntil('\n') == "line " + String(lines++);
  Serial.printf("log.txt has %u bytes, %d lines, %s\n", back.size(), lines, same ? "same" : "DIFFERENT");
  back.close();
  SD.end();
  delay(500);
}
