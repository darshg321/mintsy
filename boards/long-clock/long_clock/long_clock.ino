// Asks a flash chip who it is, once every quarter of a second. The chip answers EF 40 18 if its clock arrives as it was sent.
#include <SPI.h>
#include <driver/gpio.h>

const int SCK_PIN = 10, MOSI_PIN = 11, MISO_PIN = 12, CS = 13;

void setup() {
  Serial.begin(115200);
  pinMode(CS, OUTPUT);
  digitalWrite(CS, HIGH);
  SPI.begin(SCK_PIN, MISO_PIN, MOSI_PIN, -1);
  // as fast and strong as the pin can: that is what makes a long line ring
  gpio_set_drive_capability((gpio_num_t)SCK_PIN, GPIO_DRIVE_CAP_3);
}

void loop() {
  SPI.beginTransaction(SPISettings(10000000, MSBFIRST, SPI_MODE0));
  digitalWrite(CS, LOW);
  SPI.transfer(0x9F);
  byte maker = SPI.transfer(0), type = SPI.transfer(0), size = SPI.transfer(0);
  digitalWrite(CS, HIGH);
  SPI.endTransaction();
  Serial.printf("flash: %02X %02X %02X %s\n", maker, type, size, maker == 0xEF && type == 0x40 && size == 0x18 ? "as it should be" : "WRONG");
  delay(250);
}
