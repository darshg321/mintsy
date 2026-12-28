// Looks for a network that is not there: the radio sends now and then, which is what a supply has to stand.
#include <WiFi.h>

void setup() {
  Serial.begin(115200);
  delay(100);
  Serial.println("awake");
  WiFi.mode(WIFI_STA);
  WiFi.begin("nobody", "nothing123");
  Serial.println("radio on");
}

void loop() {
  delay(250);
  Serial.printf("up %lu\n", millis());
}
