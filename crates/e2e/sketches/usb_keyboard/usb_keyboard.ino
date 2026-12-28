// A keyboard that types a text when the button at GPIO0 is pressed: the example "KeyboardMessage" of Arduino.
#include "USB.h"
#include "USBHIDKeyboard.h"

USBHIDKeyboard Keyboard;
int before = HIGH;

void setup() {
  pinMode(0, INPUT_PULLUP);
  Keyboard.begin();
  USB.begin();
}

void loop() {
  int now = digitalRead(0);
  if (now != before && now == LOW) Keyboard.print("Hello 1");
  before = now;
  delay(10);
}
