// The usual serial port over USB OTG. It sends everything back in capitals.
#include "USB.h"
#include "USBCDC.h"

USBCDC USBSerial;

void setup() {
  USBSerial.begin();
  USB.begin();
}

void loop() {
  uint8_t data[64];
  size_t count = USBSerial.available() ? USBSerial.read(data, sizeof data) : 0;
  for (size_t i = 0; i < count; i++) data[i] = toupper(data[i]);
  if (count) USBSerial.write(data, count);
  else delay(1);
}
